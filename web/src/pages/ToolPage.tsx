import { useEffect, useRef, useState, type ReactNode } from 'react';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router';
import {
  AlertTriangle,
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  Check,
  Copy,
  Download,
  ExternalLink,
  FileCode2,
  FlaskConical,
  FolderOpen,
  Info,
  Play,
  RotateCcw,
  ShieldCheck,
  Square,
  X,
} from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { configErrors } from '../catalog/config.ts';
import { hasMetrics } from '../catalog/benchmark-format.ts';
import { canonicalJson } from '../catalog/hash.ts';
import { catalogAssetUrl } from '../catalog/validate.ts';
import {
  artifactFor,
  defaultVersion,
  exampleIsRunnable,
  findTool,
  refKey,
  selectExpectation,
  toolVersions,
} from '../catalog/model.ts';
import type { Asset, ConfigSchema, Example, Port, ToolDoc, ToolVersion } from '../catalog/types.ts';
import { BenchmarkTable } from '../components/BenchmarkTable.tsx';
import { CliCommandSnippet } from '../components/CliCommandSnippet.tsx';
import { buildToolCliCommand } from '../components/cli-command-model.ts';
import { ToolFormalProofCard } from '../components/FormalProofViewer.tsx';
import { Markdown } from '../components/Markdown.tsx';
import { ParameterForm } from '../components/ParameterForm.tsx';
import { QcSummaryCard } from '../components/QcSummaryCard.tsx';
import { extractQcSummary, tryParseJsonObject } from '../components/qc-summary-model.ts';
import { RegionSlicePanel } from '../components/RegionSlicePanel.tsx';
import { CodeBlock, Field, Hash, Mono, PageHeader, SectionHeading, StatusBadge } from '../components/design.tsx';
import { formalProofForTool } from './formalProofs.ts';
import { verificationProfileForTool } from './verificationProfiles.ts';
import { LAST_RUN, LAYERS, layerDetail, toolLayers, type ToolLayers } from '../verification/levels.ts';
import { maturityKind, outcomeKind } from '../components/status.ts';
import { downloadBlob, downloadBytes, downloadJson } from '../components/download.ts';
import {
  GHCR_CONTAINER_URL,
  GITHUB_LATEST_RELEASE_URL,
  GITHUB_REPO_URL,
  NPM_WASM_URL,
  PYPI_MOONWATER_URL,
  WORKFLOW_MODULES_URL,
  githubBlobUrl,
  githubTreeUrl,
  isRealMoonwaterTool,
  toolCrateSlug,
  toolSharedCrates,
} from '../lib/links.ts';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Checkbox } from '../components/ui/checkbox.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { Card, CardContent, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Empty, EmptyDescription, EmptyTitle } from '../components/ui/empty.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { Separator } from '../components/ui/separator.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import { formatStreamingBadge, resolveBrowserExecutionProfile } from '../workbench/environment.ts';
import {
  GZIP_DECOMPRESS_TOOL_ID,
  findGzipDecompressArtifact,
  formatGzipDecompressionNotice,
  hasGzipExtension,
  hasGzipMagic,
  isBinaryUpload,
  portSupportsOptInGzip,
} from '../workbench/gzipBoundary.ts';
import { portIndexKind, type LocalRegionSliceResult } from '../workbench/indexing.ts';
import { capTimeout, sitePolicy } from '../workbench/policy.ts';
import {
  buildToolReceipt,
  compareReceiptVerification,
  parseReceiptJson,
  type ReceiptVerificationResult,
} from '../workbench/receipt.ts';
import { formatByteCount } from '../workbench/recipeRunner.ts';
import { useWorkbench, type LocalRunInput, type OutputWritableSink } from '../workbench/useWorkbench.ts';

const TABS = ['overview', 'contract', 'source', 'examples', 'validation', 'benchmarks', 'downloads'] as const;
type Tab = (typeof TABS)[number];

const utf8Encoder = new TextEncoder();

function compareUtf8(left: string, right: string): number {
  const a = utf8Encoder.encode(left);
  const b = utf8Encoder.encode(right);
  const len = Math.min(a.length, b.length);
  for (let i = 0; i < len; i += 1) {
    if (a[i] !== b[i]) return a[i] - b[i];
  }
  return a.length - b.length;
}

type UploadedToolInput = {
  filename: string;
  size: number;
  file: File;
  originalFile?: File;
  regionSlice?: LocalRegionSliceResult;
  isBinary: boolean;
  isGzipMagic: boolean;
  previewText: string;
  tooLargeForPreview: boolean;
};

type SaveFileWritable = {
  write: (data: Uint8Array<ArrayBuffer>) => Promise<void>;
  close: () => Promise<void>;
  abort: (reason?: unknown) => Promise<void>;
};

type SaveFileHandle = {
  name: string;
  createWritable: () => Promise<SaveFileWritable>;
};

type ShowSaveFilePickerFn = (options?: { suggestedName?: string }) => Promise<SaveFileHandle>;

function getSaveFilePicker(): ShowSaveFilePickerFn | null {
  if (typeof window === 'undefined') return null;
  const candidate = (window as { showSaveFilePicker?: unknown }).showSaveFilePicker;
  return typeof candidate === 'function' ? (candidate as ShowSaveFilePickerFn) : null;
}

function suggestedOutputFilename(tool: ToolVersion, selected: Example | undefined): string {
  const id = tool.ref.id;
  const outType = tool.outputs[0]?.type.id ?? '';
  let ext = 'out';
  if (
    outType.includes('json')
    || id.endsWith('-stats')
    || id.endsWith('-qual')
    || id.endsWith('-check')
    || id.endsWith('-depth')
    || id.endsWith('-counts')
    || id.endsWith('-concordance')
  ) {
    ext = 'json';
  } else if (id === 'moonwater.bcf-to-vcf' || id.startsWith('moonwater.vcf-')) {
    ext = 'vcf';
  } else if (id === 'moonwater.vcf-to-bcf') {
    ext = 'bcf';
  } else if (id === 'moonwater.bgzf-compress') {
    ext = 'gz';
  } else if (id === 'moonwater.bam-index') {
    ext = selected?.config?.format === 'csi' ? 'csi' : 'bai';
  } else if (id.startsWith('moonwater.bam-')) {
    ext = 'bam';
  } else if (id.startsWith('moonwater.bed-')) {
    ext = 'bed';
  } else if (id.startsWith('moonwater.gff-')) {
    ext = 'gff';
  }
  return `${id}-${selected?.id ?? 'run'}.${ext}`;
}

export function ToolPage() {
  const state = useCatalog();
  const params = useParams();
  if (state.status !== 'ready') return null;
  const catalog = state.catalog;
  const toolId = params.toolId ?? '';
  const pinned = params.version;
  const version = pinned ?? defaultVersion(catalog, toolId);
  const tool = version ? findTool(catalog, toolId, version) : undefined;
  if (!tool || !version) {
    return (
      <Empty>
        <EmptyTitle>Tool not found</EmptyTitle>
        <EmptyDescription>This tool is not in snapshot {catalog.snapshot.snapshotId}.</EmptyDescription>
      </Empty>
    );
  }
  return <ToolVersionPage key={refKey(tool.ref)} tool={tool} pinned={Boolean(pinned)} />;
}

function ToolVersionPage({ tool, pinned }: { tool: ToolVersion; pinned: boolean }) {
  const state = useCatalog();
  const navigate = useNavigate();
  const [search, setSearch] = useSearchParams();
  const workbench = useWorkbench();
  const { dismiss } = workbench;
  const catalog = state.status === 'ready' ? state.catalog : undefined;
  const tab = readTab(search.get('tab'));
  const examples = catalog ? catalog.snapshot.examples.filter((example) => refKey(example.subject) === refKey(tool.ref)) : [];
  const requested = search.get('example');
  const selected = examples.find((example) => example.id === requested) ?? examples[0];
  const schema = catalog?.documents.configSchemas.find((item) => item.id === tool.configSchemaRef);
  const doc = catalog?.documents.documentation.find((item) => item.id === tool.documentationRef);
  const baseConfig = selected ? { ...tool.resolvedDefaults, ...selected.config } : { ...tool.resolvedDefaults };
  const [config, setConfig] = useState(baseConfig);
  const [configExample, setConfigExample] = useState(selected?.id ?? '');
  const [formInvalid, setFormInvalid] = useState(false);
  const [rawOpen, setRawOpen] = useState(false);
  const [localInput, setLocalInput] = useState<UploadedToolInput | null>(null);
  const [localInputError, setLocalInputError] = useState<string | null>(null);
  const [localInputs, setLocalInputs] = useState<Record<string, UploadedToolInput>>({});
  const [localVariadicInputs, setLocalVariadicInputs] = useState<Record<string, UploadedToolInput[]>>({});
  const [localInputErrors, setLocalInputErrors] = useState<Record<string, string>>({});
  const [decompressGzip, setDecompressGzip] = useState(false);
  const [decompressGzipPorts, setDecompressGzipPorts] = useState<Record<string, boolean>>({});
  if ((selected?.id ?? '') !== configExample) {
    setConfigExample(selected?.id ?? '');
    setConfig(baseConfig);
    setFormInvalid(false);
    setLocalInput(null);
    setLocalInputError(null);
    setLocalInputs({});
    setLocalVariadicInputs({});
    setLocalInputErrors({});
    setDecompressGzip(false);
    setDecompressGzipPorts({});
  }
  useEffect(() => {
    dismiss();
  }, [selected?.id, dismiss]);
  if (!catalog) return null;

  const isMultiInput = Boolean(selected?.inputs);
  const artifact = artifactFor(catalog, selected?.executableArtifactId);
  const runnable = Boolean(selected && exampleIsRunnable(selected, artifact));
  const gzipArtifact = findGzipDecompressArtifact(catalog);
  const singlePortSupportsGzip = portSupportsOptInGzip(tool.inputs[0]?.semanticContractRef);
  const canOptInGzip = Boolean(
    runnable
    && gzipArtifact
    && tool.ref.id !== GZIP_DECOMPRESS_TOOL_ID
    && (isMultiInput || singlePortSupportsGzip),
  );
  const selectedDecompressPorts = isMultiInput
    ? Object.entries(decompressGzipPorts)
        .filter(([, checked]) => checked)
        .map(([portName]) => portName)
        .sort()
    : [];
  const downloadable = catalog.snapshot.artifacts.find((item) => tool.artifactIds.includes(item.id) && item.asset.redistribution === 'allowed');
  const errors = schema ? configErrors(schema, config) : ['Configuration schema is missing.'];
  const uploadedPortNames = [
    ...new Set([...Object.keys(localInputs), ...Object.keys(localVariadicInputs)]),
  ].sort();
  const hasAnyLocalPortError = Object.keys(localInputErrors).length > 0;
  const expectation = selected
    ? isMultiInput && uploadedPortNames.length > 0
      ? {
          kind: 'not-applicable' as const,
          summary: `Local file(s) loaded for port(s) ${uploadedPortNames.join(', ')}; published fixture comparison applies only to the unmodified catalog fixtures.`,
        }
      : localInput
        ? {
            kind: 'not-applicable' as const,
            summary: `Local file "${localInput.filename}" is loaded; published fixture comparison applies only to the unmodified catalog fixture.`,
          }
        : (isMultiInput ? selectedDecompressPorts.length > 0 : decompressGzip) && canOptInGzip
          ? {
              kind: 'not-applicable' as const,
              summary: 'Opt-in gzip decompression is enabled; published fixture comparison applies only to the unmodified catalog fixture.',
            }
          : selectExpectation(examples, tool.resolvedDefaults, selected, config)
    : undefined;
  const policy = expectation?.kind === 'compare'
    ? catalog.documents.comparisonPolicies.find((item) => item.id === expectation.policyId)
    : undefined;
  const budget = catalog.documents.executionBudgets.find((item) => item.exampleId === selected?.id)?.timeoutMs;
  const validation = catalog.documents.scientificValidation.find((item) => refKey(item.subject) === refKey(tool.ref));
  const isFixtureRecord = tool.ref.id.startsWith('dev.') || tool.ref.id.startsWith('fixture.');

  function setTab(next: Tab) {
    const params = new URLSearchParams(search);
    params.set('tab', next);
    setSearch(params);
  }

  function selectExample(id: string) {
    const params = new URLSearchParams(search);
    params.set('tab', 'examples');
    params.set('example', id);
    setSearch(params);
  }

  async function readUploadedFile(file: File): Promise<{ ok: true; uploaded: UploadedToolInput } | { ok: false; error: string }> {
    try {
      const headLen = Math.min(file.size, 8192);
      const headBytes = headLen > 0
        ? new Uint8Array(await file.slice(0, headLen).arrayBuffer())
        : new Uint8Array(0);
      const binary = isBinaryUpload(file.name, headBytes);
      const gzipMagic = hasGzipMagic(headBytes);
      const tooLarge = !binary && file.size > sitePolicy.previewBudgetBytes;
      let previewText = '';
      if (!binary && !tooLarge && file.size > 0) {
        const previewByteLen = Math.min(file.size, 32 * 1024);
        const previewSlice = previewByteLen <= headLen
          ? headBytes.subarray(0, previewByteLen)
          : new Uint8Array(await file.slice(0, previewByteLen).arrayBuffer());
        previewText = new TextDecoder().decode(previewSlice).slice(0, 8000);
      }
      return {
        ok: true,
        uploaded: {
          filename: file.name,
          size: file.size,
          file,
          isBinary: binary,
          isGzipMagic: gzipMagic,
          previewText,
          tooLargeForPreview: tooLarge,
        },
      };
    } catch {
      return { ok: false, error: `Could not read local file "${file.name}".` };
    }
  }

  async function handleFileUpload(file: File | undefined) {
    if (!file) return;
    const result = await readUploadedFile(file);
    if (!result.ok) {
      setLocalInputError(result.error);
      return;
    }
    setLocalInput(result.uploaded);
    setLocalInputError(null);
    dismiss();
  }

  async function handlePortFileUpload(portName: string, file: File | undefined) {
    if (!file) return;
    const result = await readUploadedFile(file);
    if (!result.ok) {
      setLocalInputErrors((prev) => ({ ...prev, [portName]: result.error }));
      return;
    }
    setLocalInputs((prev) => ({ ...prev, [portName]: result.uploaded }));
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  async function handleVariadicPortFilesAdd(portName: string, fileList: FileList | null) {
    if (!fileList || fileList.length === 0) return;
    const files = Array.from(fileList);
    const results = await Promise.all(files.map((file) => readUploadedFile(file)));
    const firstErr = results.find((r): r is { ok: false; error: string } => !r.ok);
    if (firstErr) {
      setLocalInputErrors((prev) => ({ ...prev, [portName]: firstErr.error }));
      return;
    }
    const added = results
      .filter((r): r is { ok: true; uploaded: UploadedToolInput } => r.ok)
      .map((r) => r.uploaded)
      .sort((a, b) => compareUtf8(a.filename, b.filename));
    setLocalVariadicInputs((prev) => ({
      ...prev,
      [portName]: [...(prev[portName] ?? []), ...added],
    }));
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  function handleVariadicPortMove(portName: string, index: number, delta: -1 | 1) {
    setLocalVariadicInputs((prev) => {
      const list = prev[portName];
      if (!list) return prev;
      const target = index + delta;
      if (target < 0 || target >= list.length) return prev;
      const next = [...list];
      const [moved] = next.splice(index, 1);
      next.splice(target, 0, moved);
      return { ...prev, [portName]: next };
    });
    dismiss();
  }

  function handleVariadicPortSort(portName: string) {
    setLocalVariadicInputs((prev) => {
      const list = prev[portName];
      if (!list) return prev;
      return { ...prev, [portName]: [...list].sort((a, b) => compareUtf8(a.filename, b.filename)) };
    });
    dismiss();
  }

  function handleVariadicPortRemove(portName: string, index: number) {
    setLocalVariadicInputs((prev) => {
      const list = prev[portName];
      if (!list) return prev;
      const nextList = list.filter((_, idx) => idx !== index);
      if (nextList.length === 0) {
        const next = { ...prev };
        delete next[portName];
        return next;
      }
      return { ...prev, [portName]: nextList };
    });
    dismiss();
  }

  function clearLocalVariadicPortInput(portName: string) {
    setLocalVariadicInputs((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  function clearLocalInput() {
    setLocalInput(null);
    setLocalInputError(null);
    dismiss();
  }

  async function handleApplyLocalSlice(sliceResult: LocalRegionSliceResult) {
    if (!localInput) return;
    const sourceFile = localInput.originalFile ?? localInput.file;
    const read = await readUploadedFile(sliceResult.file);
    if (!read.ok) {
      setLocalInputError(read.error);
      return;
    }
    setLocalInput({
      ...read.uploaded,
      originalFile: sourceFile,
      regionSlice: sliceResult,
    });
    if (sliceResult.kind === 'tabix') {
      setDecompressGzip(false);
    }
    setLocalInputError(null);
    dismiss();
  }

  async function handleClearLocalSlice() {
    if (!localInput?.originalFile) return;
    const read = await readUploadedFile(localInput.originalFile);
    if (!read.ok) {
      setLocalInputError(read.error);
      return;
    }
    setLocalInput(read.uploaded);
    setLocalInputError(null);
    dismiss();
  }

  async function handleApplyPortSlice(portName: string, sliceResult: LocalRegionSliceResult) {
    const current = localInputs[portName];
    if (!current) return;
    const sourceFile = current.originalFile ?? current.file;
    const read = await readUploadedFile(sliceResult.file);
    if (!read.ok) {
      setLocalInputErrors((prev) => ({ ...prev, [portName]: read.error }));
      return;
    }
    setLocalInputs((prev) => ({
      ...prev,
      [portName]: {
        ...read.uploaded,
        originalFile: sourceFile,
        regionSlice: sliceResult,
      },
    }));
    if (sliceResult.kind === 'tabix') {
      setDecompressGzipPorts((prev) => ({ ...prev, [portName]: false }));
    }
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  async function handleClearPortSlice(portName: string) {
    const current = localInputs[portName];
    if (!current?.originalFile) return;
    const read = await readUploadedFile(current.originalFile);
    if (!read.ok) {
      setLocalInputErrors((prev) => ({ ...prev, [portName]: read.error }));
      return;
    }
    setLocalInputs((prev) => ({ ...prev, [portName]: read.uploaded }));
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  function clearLocalPortInput(portName: string) {
    setLocalInputs((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    setLocalInputErrors((prev) => {
      const next = { ...prev };
      delete next[portName];
      return next;
    });
    dismiss();
  }

  function resetExample() {
    setConfig({ ...tool.resolvedDefaults, ...selected?.config });
    setLocalInput(null);
    setLocalInputError(null);
    setLocalInputs({});
    setLocalVariadicInputs({});
    setLocalInputErrors({});
    setDecompressGzip(false);
    setDecompressGzipPorts({});
    dismiss();
  }

  const busy = ['preparing', 'ready', 'running', 'comparing'].includes(workbench.view.phase);
  const blocked = busy || formInvalid || errors.length > 0 || Boolean(localInputError) || hasAnyLocalPortError;

  return (
    <div className="space-y-8">
      <PageHeader eyebrow={tool.ref.id} title={tool.name} description={tool.summary}>
        <div className="flex flex-wrap items-center gap-2 pt-1 text-sm text-muted-foreground">
          <span>{pinned ? 'Pinned version' : 'Default version'} <Mono className="text-foreground">{tool.ref.version}</Mono></span>
          <StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge>
          {!pinned ? (
            <span>
              This URL tracks the default version.{' '}
              <Link className="font-medium text-foreground underline underline-offset-4" to={versionHref(tool, search)}>Open the pinned version</Link>
            </span>
          ) : null}
        </div>
      </PageHeader>
      <div className="space-y-3">
        {(() => {
          const layers = toolLayers(tool.ref.id);
          const summaryBits = layers ? LAYERS.filter((layer) => layers.has[layer.id]).map((layer) => (layer.id === 'tests' ? layerDetail(layers, 'tests') : layer.id === 'cross' ? `cross-validated with ${layerDetail(layers, 'cross')}` : layer.id === 'fuzz' ? 'fuzzed' : layer.id === 'proof' ? 'Lean 4 proof' : 'Python oracle')) : [];
          return (
            <Alert variant="muted" data-testid="tool-status-banner">
              <Info />
              <AlertDescription className="space-y-1">
                <div>
                  {isFixtureRecord
                    ? 'Development fixture. Not a released Moonwater tool. '
                    : tool.maturity === 'released'
                      ? 'Released Moonwater microtool (v1.0.0 frozen contract). '
                      : 'Experimental Moonwater microtool. Not yet frozen at 1.0.0. '}
                  {validation?.state === 'provided-with-scope'
                    ? `Scientifically validated within this scope: ${validation.scope ?? 'not stated'}.`
                    : 'Not scientifically validated.'}
                </div>
                {layers ? (
                  <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
                    <span className="font-medium text-foreground">Checked by:</span>
                    <span>{summaryBits.join(' · ')}</span>
                    {tab !== 'validation' ? (
                      <button
                        type="button"
                        onClick={() => setTab('validation')}
                        className="font-medium text-foreground underline underline-offset-4"
                      >
                        View verification details
                      </button>
                    ) : null}
                  </div>
                ) : null}
              </AlertDescription>
            </Alert>
          );
        })()}
        {tool.maturity === 'deprecated' ? (
          <Alert variant="destructive">
            <AlertTriangle />
            <AlertDescription>Deprecated. Historical records on this version do not apply to other releases.</AlertDescription>
          </Alert>
        ) : null}
      </div>
      <div className="grid gap-8 lg:grid-cols-[minmax(0,1fr)_17rem]">
        <div className="order-2 min-w-0 space-y-6 lg:order-1">
          <Tabs value={tab} onValueChange={(value) => setTab(readTab(value))}>
            <TabsList aria-label="Tool sections" className="justify-start">
              {TABS.map((item) => (
                <TabsTrigger key={item} value={item} className="flex-none capitalize">{item}</TabsTrigger>
              ))}
            </TabsList>
            <TabsContent value={tab} className="pt-2">
              {tab === 'overview' && doc ? <Overview doc={doc} tool={tool} /> : null}
              {tab === 'contract' && schema ? (
                <ContractPanel tool={tool} doc={doc} schema={schema} config={config} onChange={setConfig} onInvalid={setFormInvalid} />
              ) : null}
              {tab === 'source' ? <SourcePanel tool={tool} /> : null}
              {tab === 'examples' ? (
                <ExamplesPanel
                  examples={examples}
                  selected={selected}
                  onSelect={selectExample}
                  onReset={resetExample}
                  schema={schema}
                  config={config}
                  onChange={setConfig}
                  onInvalid={setFormInvalid}
                  expectation={expectation}
                  view={workbench.view}
                  tool={tool}
                  budget={capTimeout(budget)}
                  runnable={runnable}
                  busy={busy}
                  localInput={localInput}
                  localInputError={localInputError}
                  onUploadFile={handleFileUpload}
                  onClearLocalInput={clearLocalInput}
                  onApplyLocalSlice={handleApplyLocalSlice}
                  onClearLocalSlice={handleClearLocalSlice}
                  localInputs={localInputs}
                  localVariadicInputs={localVariadicInputs}
                  localInputErrors={localInputErrors}
                  onUploadPortFile={handlePortFileUpload}
                  onClearLocalPortInput={clearLocalPortInput}
                  onAddVariadicPortFiles={handleVariadicPortFilesAdd}
                  onMoveVariadicPortFile={handleVariadicPortMove}
                  onSortVariadicPortFiles={handleVariadicPortSort}
                  onRemoveVariadicPortFile={handleVariadicPortRemove}
                  onClearLocalVariadicPortInput={clearLocalVariadicPortInput}
                  onApplyPortSlice={handleApplyPortSlice}
                  onClearPortSlice={handleClearPortSlice}
                  canOptInGzip={canOptInGzip}
                  decompressGzip={decompressGzip}
                  onDecompressGzipChange={setDecompressGzip}
                  decompressGzipPorts={decompressGzipPorts}
                  onDecompressGzipPortChange={(portName, checked) => {
                    setDecompressGzipPorts((prev) => ({ ...prev, [portName]: checked }));
                  }}
                />
              ) : null}
              {tab === 'validation' ? <ValidationPanel tool={tool} /> : null}
              {tab === 'benchmarks' ? <BenchmarksPanel tool={tool} /> : null}
              {tab === 'downloads' ? <DownloadsPanel tool={tool} /> : null}
            </TabsContent>
          </Tabs>
          <Separator />
          <Collapsible open={rawOpen} onOpenChange={setRawOpen}>
            <CollapsibleTrigger asChild>
              <Button type="button" variant="ghost" size="sm" className="-ml-3 text-muted-foreground">
                <FileCode2 /> {rawOpen ? 'Hide raw metadata' : 'Show raw metadata'}
              </Button>
            </CollapsibleTrigger>
            <CollapsibleContent>
              <CodeBlock id="raw-metadata" className="mt-2">{JSON.stringify(tool.ref, null, 2)}</CodeBlock>
            </CollapsibleContent>
          </Collapsible>
        </div>
        <aside className="order-1 lg:order-2">
          <Card className="gap-4 py-5 lg:sticky lg:top-20">
            <CardHeader className="px-5">
              <CardTitle className="text-sm">This version</CardTitle>
            </CardHeader>
            <CardContent className="space-y-4 px-5">
              <div className="flex flex-col gap-2">
                {runnable && artifact ? (
                  <Button
                    type="button"
                    aria-disabled={blocked}
                    onClick={() => {
                      if (blocked || !selected || !expectation) return;
                      setTab('examples');
                      const mappedLocalInputs: Record<string, LocalRunInput | LocalRunInput[]> | undefined =
                        isMultiInput && uploadedPortNames.length > 0
                          ? {
                              ...Object.fromEntries(
                                Object.entries(localInputs).map(([portName, uploaded]) => [
                                  portName,
                                  { kind: 'local' as const, filename: uploaded.filename, file: uploaded.file },
                                ]),
                              ),
                              ...Object.fromEntries(
                                Object.entries(localVariadicInputs).map(([portName, list]) => [
                                  portName,
                                  list.map((uploaded) => ({
                                    kind: 'local' as const,
                                    filename: uploaded.filename,
                                    file: uploaded.file,
                                  })),
                                ]),
                              ),
                            }
                          : undefined;
                      const wantsGzip = canOptInGzip && (isMultiInput ? selectedDecompressPorts.length > 0 : decompressGzip);
                      void workbench.run({
                        snapshotId: catalog.snapshot.snapshotId,
                        tool: tool.ref,
                        exampleId: selected.id,
                        artifact,
                        input: selected.input,
                        inputPortName: tool.inputs[0]?.name,
                        inputs: selected.inputs,
                        localInput: localInput
                          ? { kind: 'local', filename: localInput.filename, file: localInput.file }
                          : undefined,
                        localInputs: mappedLocalInputs,
                        moduleAsset: artifact.asset,
                        config,
                        expectation,
                        policy,
                        timeoutMs: budget,
                        gzipDecompressArtifact: wantsGzip ? gzipArtifact : undefined,
                        decompressPorts: wantsGzip && isMultiInput ? selectedDecompressPorts : undefined,
                      });
                    }}
                  >
                    <Play /> Run example
                  </Button>
                ) : null}
                {runnable
                  && artifact
                  && getSaveFilePicker() !== null
                  && artifact.demoAdapterId !== 'calibration-abi-v1'
                  && verificationProfileForTool(tool.ref.id)?.streamingInvariant !== false ? (
                    <Button
                      type="button"
                      variant="outline"
                      data-testid="stream-output-to-disk-btn"
                      aria-disabled={blocked}
                      onClick={() => {
                        if (blocked || !selected || !artifact) return;
                        const picker = getSaveFilePicker();
                        if (!picker) return;
                        void (async () => {
                          let handle: SaveFileHandle;
                          try {
                            handle = await picker({ suggestedName: suggestedOutputFilename(tool, selected) });
                          } catch (err) {
                            if (err instanceof DOMException && err.name === 'AbortError') return;
                            return;
                          }
                          let writable: SaveFileWritable;
                          try {
                            writable = await handle.createWritable();
                          } catch {
                            return;
                          }
                          const outputSink: OutputWritableSink = {
                            filename: handle.name,
                            write: async (chunk) => {
                              await writable.write(chunk.slice());
                            },
                            close: async () => {
                              await writable.close();
                            },
                            abort: async (reason) => {
                              await writable.abort(reason);
                            },
                          };
                          setTab('examples');
                          const mappedLocalInputs: Record<string, LocalRunInput | LocalRunInput[]> | undefined =
                            isMultiInput && uploadedPortNames.length > 0
                              ? {
                                  ...Object.fromEntries(
                                    Object.entries(localInputs).map(([portName, uploaded]) => [
                                      portName,
                                      { kind: 'local' as const, filename: uploaded.filename, file: uploaded.file },
                                    ]),
                                  ),
                                  ...Object.fromEntries(
                                    Object.entries(localVariadicInputs).map(([portName, list]) => [
                                      portName,
                                      list.map((uploaded) => ({
                                        kind: 'local' as const,
                                        filename: uploaded.filename,
                                        file: uploaded.file,
                                      })),
                                    ]),
                                  ),
                                }
                              : undefined;
                          const wantsGzip = canOptInGzip && (isMultiInput ? selectedDecompressPorts.length > 0 : decompressGzip);
                          await workbench.run({
                            snapshotId: catalog.snapshot.snapshotId,
                            tool: tool.ref,
                            exampleId: selected.id,
                            artifact,
                            input: selected.input,
                            inputPortName: tool.inputs[0]?.name,
                            inputs: selected.inputs,
                            localInput: localInput
                              ? { kind: 'local', filename: localInput.filename, file: localInput.file }
                              : undefined,
                            localInputs: mappedLocalInputs,
                            moduleAsset: artifact.asset,
                            config,
                            expectation: expectation ?? {
                              kind: 'not-applicable',
                              summary: 'Output streamed directly to disk sink.',
                            },
                            policy,
                            timeoutMs: budget,
                            gzipDecompressArtifact: wantsGzip ? gzipArtifact : undefined,
                            decompressPorts: wantsGzip && isMultiInput ? selectedDecompressPorts : undefined,
                            outputSink,
                          });
                        })();
                      }}
                    >
                      <Download /> Stream output to disk
                    </Button>
                  ) : null}
                {!runnable && downloadable ? (
                  <Button asChild>
                    <a href={catalogAssetUrl(downloadable.asset.path)} download>
                      <Download /> Download {downloadable.asset.path.split('/').pop()}
                    </a>
                  </Button>
                ) : null}
                {!runnable && !downloadable ? (
                  <Button type="button" onClick={() => setTab('contract')}>Read contract</Button>
                ) : null}
                <Button type="button" variant="outline" disabled={!busy} onClick={workbench.cancel}>
                  <Square /> Cancel
                </Button>
              </div>
              {formInvalid || errors.length > 0 ? <p className="text-sm text-destructive">{errors[0] ?? 'Fix the configuration before running.'}</p> : null}
              <p role="status" className="min-h-5 text-sm text-muted-foreground empty:hidden">{workbench.view.summary}</p>
              <Field label="Version" htmlFor="version-switch">
                <NativeSelect
                  id="version-switch"
                  className="h-8 font-mono text-xs"
                  value={tool.ref.version}
                  onChange={(event) => {
                    const next = new URLSearchParams(search);
                    next.delete('example');
                    const query = next.toString();
                    void navigate(`/tools/${tool.ref.id}/versions/${event.target.value}${query ? `?${query}` : ''}`);
                  }}
                >
                  {toolVersions(catalog, tool.ref.id).map((item) => <option key={item.ref.version} value={item.ref.version}>{item.ref.version}</option>)}
                </NativeSelect>
              </Field>
            </CardContent>
          </Card>
        </aside>
      </div>
    </div>
  );
}

function Section({ title, description, children, id }: { title: string; description?: ReactNode; children: ReactNode; id?: string }) {
  return (
    <section id={id} className="scroll-mt-20 space-y-3">
      <div className="space-y-1">
        <SectionHeading>{title}</SectionHeading>
        {description ? <p className="text-sm text-muted-foreground">{description}</p> : null}
      </div>
      {children}
    </section>
  );
}

function BulletList({ items }: { items: string[] }) {
  return <ul className="list-disc space-y-1.5 pl-5 text-sm leading-6 marker:text-muted-foreground">{items.map((item) => <li key={item}>{item}</li>)}</ul>;
}

function Overview({ doc, tool }: { doc: ToolDoc; tool: ToolVersion }) {
  return (
    <div className="max-w-3xl space-y-8">
      <p className="text-[0.9375rem] leading-7">{doc.whenToUse}</p>
      <div className="grid gap-3 sm:grid-cols-2">
        <PortCard label="Inputs" ports={tool.inputs} />
        <PortCard label="Outputs" ports={tool.outputs} />
      </div>
      <Section title="When not to use it"><p className="text-sm leading-6">{doc.whenNotToUse}</p></Section>
      <Section title="Assumptions"><BulletList items={doc.assumptions} /></Section>
      <Section title="Limitations"><BulletList items={doc.limitations} /></Section>
      <Section title="References">
        <ul className="space-y-1.5 text-sm leading-6">{doc.references.map((item) => <li key={item.label}><span className="font-medium">{item.label}.</span> <span className="text-muted-foreground">{item.note}</span></li>)}</ul>
      </Section>
      <Markdown source={doc.markdown} />
    </div>
  );
}

function PortCard({ label, ports }: { label: string; ports: Port[] }) {
  return (
    <Card className="gap-0 py-0 shadow-none">
      <Link
        to="?tab=contract"
        className="block rounded-xl p-3 outline-none transition-colors hover:bg-muted/40 focus-visible:ring-[3px] focus-visible:ring-ring/50"
      >
        <p className="text-xs text-muted-foreground">{label}</p>
        {ports.length === 0 ? <p className="mt-1 font-mono text-[0.8125rem]">none</p> : null}
        <ul className="mt-1 space-y-1.5">
          {ports.map((port) => (
            <li key={port.name}>
              <p className="font-mono text-[0.8125rem]">{port.name}</p>
              <p className="break-all font-mono text-xs text-muted-foreground">{port.type.id} v{port.type.version}</p>
            </li>
          ))}
        </ul>
      </Link>
    </Card>
  );
}

function ContractPanel({
  tool,
  doc,
  schema,
  config,
  onChange,
  onInvalid,
}: {
  tool: ToolVersion;
  doc: ToolDoc | undefined;
  schema: ConfigSchema;
  config: Record<string, unknown>;
  onChange: (config: Record<string, unknown>) => void;
  onInvalid: (invalid: boolean) => void;
}) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const complexity = doc?.complexity;
  return (
    <div className="space-y-8">
      <PortTable title="Inputs" ports={tool.inputs} />
      <PortTable title="Outputs" ports={tool.outputs} />
      {complexity ? (
        <Section title="Complexity" id="complexity" description="Analytical time and memory scaling contract (separate from measured benchmarks).">
          <div className="rounded-lg border">
            <Table>
              <caption className="sr-only">Time and space complexity</caption>
              <TableBody>
                {complexity.summary ? <TableRow><TableHead scope="row" className="w-36">Summary</TableHead><TableCell className="whitespace-normal">{complexity.summary}</TableCell></TableRow> : null}
                <TableRow><TableHead scope="row" className="w-36">Time</TableHead><TableCell className="font-mono text-[0.8125rem]">{complexity.time}</TableCell></TableRow>
                <TableRow><TableHead scope="row">Space (RAM)</TableHead><TableCell className="font-mono text-[0.8125rem]">{complexity.space}</TableCell></TableRow>
                <TableRow>
                  <TableHead scope="row" className="align-top pt-2.5">Variables</TableHead>
                  <TableCell>
                    <ul className="space-y-1">
                      {complexity.variables.map((item) => <li key={item} className="font-mono text-[0.8125rem]">{item}</li>)}
                    </ul>
                  </TableCell>
                </TableRow>
                <TableRow><TableHead scope="row" className="align-top pt-2.5">Notes</TableHead><TableCell className="whitespace-normal text-muted-foreground">{complexity.note}</TableCell></TableRow>
              </TableBody>
            </Table>
          </div>
        </Section>
      ) : null}
      {doc?.dataFlow ? (
        <Section
          title="Data-flow profile"
          id="data-flow"
          description="Standalone integration and pipeline buffer-sizing contract (execution guidance; never alters scientific output)."
        >
          <div className="rounded-lg border" data-testid="tool-dataflow-card">
            <Table>
              <caption className="sr-only">Microtool data-flow profile</caption>
              <TableBody>
                <TableRow>
                  <TableHead scope="row" className="w-40">Memory class</TableHead>
                  <TableCell><Mono>{doc.dataFlow.memoryClass}</Mono></TableCell>
                </TableRow>
                <TableRow>
                  <TableHead scope="row" className="align-top pt-2.5">Port roles (drain order)</TableHead>
                  <TableCell className="whitespace-normal">
                    <div className="flex flex-wrap gap-1.5">
                      {doc.dataFlow.inputPorts.map((entry, idx) => (
                        <Badge key={entry.port} variant={entry.role === 'stream-probe' ? 'secondary' : 'outline'}>
                          <Mono>{idx + 1}. {entry.port}</Mono>: {entry.role}
                        </Badge>
                      ))}
                    </div>
                  </TableCell>
                </TableRow>
                <TableRow>
                  <TableHead scope="row">Emission &amp; breaker</TableHead>
                  <TableCell className="whitespace-normal">
                    <div className="flex flex-wrap items-center gap-2">
                      <Mono>{doc.dataFlow.emission}</Mono>
                      {doc.dataFlow.pipelineBreaker ? (
                        <Badge variant="outline">pipelineBreaker: true</Badge>
                      ) : (
                        <Badge variant="secondary">pipelineBreaker: false</Badge>
                      )}
                    </div>
                  </TableCell>
                </TableRow>
                <TableRow>
                  <TableHead scope="row">Volume &amp; weight</TableHead>
                  <TableCell>
                    <Mono>{doc.dataFlow.volumeProfile}</Mono> · <Mono>{doc.dataFlow.computeWeight}</Mono>
                  </TableCell>
                </TableRow>
                <TableRow>
                  <TableHead scope="row" className="align-top pt-2.5">Host guidance</TableHead>
                  <TableCell className="whitespace-normal text-muted-foreground">{doc.dataFlow.hostGuidance}</TableCell>
                </TableRow>
              </TableBody>
            </Table>
          </div>
        </Section>
      ) : null}
      <Section title="Scientific parameters">
        <ParameterForm schema={schema} config={config} resetKey={refKey(tool.ref)} onChange={onChange} onInvalid={onInvalid} />
        <Button type="button" variant="outline" size="sm" onClick={() => downloadJson(`${tool.ref.id}-${tool.ref.version}-defaults.json`, tool.resolvedDefaults)}>
          <Download /> Export defaults
        </Button>
      </Section>
      <Section title="Execution settings">
        <p className="text-sm leading-6 text-muted-foreground">
          Site policy caps a non-streaming browser run at {sitePolicy.executeTimeoutMs / 1000} seconds, inputs at 5 MiB, and module plus assets at 50 MiB.
          Streaming-capable (<Mono>moonwater-stream-v1</Mono>) modules stream local files in bounded{' '}
          <Mono>{formatStreamingBadge(resolveBrowserExecutionProfile().chunkBytes)}</Mono> chunks without loading the entire file into RAM.
          These are execution settings, not scientific parameters, and never affect scientific results or SHA-256 provenance receipts.
          {tool.ref.id === 'dev.byte-census' ? ' The calibration arena is 64 KiB.' : ''}
        </p>
      </Section>
    </div>
  );
}

function SourcePanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const files = tool.sourceFiles ?? [];
  if (files.length === 0) {
    return <EmptyPanel>No copyable source files are published for this version.</EmptyPanel>;
  }
  const crateSlug = toolCrateSlug(tool.ref.id);
  const sharedCrates = toolSharedCrates(tool.ref.id);
  return (
    <div className="space-y-6">
      <p className="max-w-3xl text-sm leading-6 text-muted-foreground">
        Inspect and copy the exact versioned Rust source directly into your project. Upstream Moonwater conformance evidence applies only to the unmodified version{' '}
        <Mono className="text-foreground">{tool.ref.version}</Mono>.
      </p>
      {crateSlug ? (
        <section
          data-testid="tool-source-workspace"
          className="space-y-4 rounded-lg border bg-muted/20 p-4 text-sm"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h2 className="font-medium text-foreground">Public Repository &amp; Internal Crate Dependencies</h2>
              <p className="text-xs text-muted-foreground">
                Inspect the complete Cargo crate, shared internal format crate(s), written contract, and reference verifier on GitHub, or vendor the full compilable layout offline.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button asChild variant="outline" size="sm" className="bg-background">
                <a href={githubTreeUrl(`crates/${crateSlug}`)} target="_blank" rel="noreferrer">
                  <ExternalLink /> crates/{crateSlug}
                </a>
              </Button>
              <Button asChild variant="ghost" size="sm">
                <a href={githubBlobUrl(`specs/tools/${crateSlug}-v1.md`)} target="_blank" rel="noreferrer">
                  <ExternalLink /> Spec
                </a>
              </Button>
              <Button asChild variant="ghost" size="sm">
                <a href={githubBlobUrl(`validation/${crateSlug}/verify_reference.py`)} target="_blank" rel="noreferrer">
                  <ExternalLink /> Verifier
                </a>
              </Button>
            </div>
          </div>

          <div className="space-y-2">
            <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
              Shared internal format crates ({sharedCrates.length})
            </p>
            {sharedCrates.length === 0 ? (
              <p className="text-xs text-muted-foreground">
                None — standalone microtool crate (no internal format crate dependency).
              </p>
            ) : (
              <ul className="grid gap-2 sm:grid-cols-2">
                {sharedCrates.map((crate) => (
                  <li key={crate.crateName} className="rounded-md border bg-background p-2.5">
                    <div className="flex items-center justify-between gap-2">
                      <a
                        href={githubTreeUrl(crate.repoPath)}
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-1 font-mono text-xs font-medium text-foreground underline underline-offset-4"
                      >
                        {crate.crateName}
                        <ExternalLink className="size-3" />
                      </a>
                      <Badge variant="outline" className="font-mono text-[0.6875rem] font-normal">
                        {crate.depsNote}
                      </Badge>
                    </div>
                    <p className="mt-1 text-xs text-muted-foreground">{crate.summary}</p>
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div className="space-y-1.5">
            <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
              Vendor complete offline source (includes required internal crates)
            </p>
            <CodeBlock>{`moonwater vendor ${tool.ref.id} --out ./vendor`}</CodeBlock>
          </div>
        </section>
      ) : null}
      {files.map((asset) => {
        const license = asset.licenseRef
          ? state.catalog.documents.licenses.find((item) => item.id === asset.licenseRef)
          : undefined;
        return <SourceFileCard key={asset.path} asset={asset} licenseName={license?.name} />;
      })}
    </div>
  );
}

function SourceFileCard({ asset, licenseName }: { asset: Asset; licenseName?: string }) {
  const filename = asset.path.split('/').pop() ?? asset.path;
  const text = useAssetText(asset, sitePolicy.previewBudgetBytes);
  const [copied, setCopied] = useState<'idle' | 'copied' | 'failed'>('idle');
  const ready = asset.redistribution === 'allowed' && text !== 'Loading fixture.' && !text.startsWith('Asset ');

  async function copySource() {
    try {
      await navigator.clipboard.writeText(text);
      setCopied('copied');
    } catch {
      setCopied('failed');
    }
  }

  return (
    <article className="overflow-hidden rounded-lg border">
      <div className="flex flex-wrap items-center justify-between gap-3 border-b bg-muted/40 px-4 py-2.5">
        <div className="min-w-0">
          <h2 className="font-mono text-sm font-medium">{filename}</h2>
          <p className="text-xs text-muted-foreground">
            {asset.bytes} bytes{licenseName ? ` · ${licenseName}` : ''} · SHA-256 <Hash value={asset.sha256} />
          </p>
        </div>
        {asset.redistribution === 'allowed' ? (
          <div className="flex flex-wrap items-center gap-2">
            <Button asChild variant="ghost" size="sm">
              <a href={catalogAssetUrl(asset.path)} download={filename}><Download /> Download {filename}</a>
            </Button>
            <Button type="button" variant="outline" size="sm" className="bg-background" disabled={!ready} onClick={() => void copySource()}>
              {copied === 'copied' ? <Check /> : <Copy />}
              {copied === 'copied' ? 'Copied source' : 'Copy source'}
            </Button>
          </div>
        ) : null}
      </div>
      {copied === 'failed' ? <p className="border-b px-4 py-2 text-xs text-muted-foreground">Clipboard access was unavailable. Use Download {filename} instead.</p> : null}
      <pre aria-label={`Source code for ${filename}`} className="max-h-[32rem] overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{text}</pre>
    </article>
  );
}

function ExamplesPanel(props: {
  examples: Example[];
  selected: Example | undefined;
  onSelect: (id: string) => void;
  onReset: () => void;
  schema: ConfigSchema | undefined;
  config: Record<string, unknown>;
  onChange: (config: Record<string, unknown>) => void;
  onInvalid: (invalid: boolean) => void;
  expectation: ReturnType<typeof selectExpectation> | undefined;
  view: ReturnType<typeof useWorkbench>['view'];
  tool: ToolVersion;
  budget: number;
  runnable: boolean;
  busy: boolean;
  localInput: UploadedToolInput | null;
  localInputError: string | null;
  onUploadFile: (file: File | undefined) => Promise<void>;
  onClearLocalInput: () => void;
  onApplyLocalSlice: (slice: LocalRegionSliceResult) => Promise<void>;
  onClearLocalSlice: () => Promise<void>;
  localInputs: Record<string, UploadedToolInput>;
  localVariadicInputs: Record<string, UploadedToolInput[]>;
  localInputErrors: Record<string, string>;
  onUploadPortFile: (portName: string, file: File | undefined) => Promise<void>;
  onClearLocalPortInput: (portName: string) => void;
  onAddVariadicPortFiles: (portName: string, files: FileList | null) => Promise<void>;
  onMoveVariadicPortFile: (portName: string, index: number, delta: -1 | 1) => void;
  onSortVariadicPortFiles: (portName: string) => void;
  onRemoveVariadicPortFile: (portName: string, index: number) => void;
  onClearLocalVariadicPortInput: (portName: string) => void;
  onApplyPortSlice: (portName: string, slice: LocalRegionSliceResult) => Promise<void>;
  onClearPortSlice: (portName: string) => Promise<void>;
  canOptInGzip: boolean;
  decompressGzip: boolean;
  onDecompressGzipChange: (checked: boolean) => void;
  decompressGzipPorts: Record<string, boolean>;
  onDecompressGzipPortChange: (portName: string, checked: boolean) => void;
}) {
  const preview = useAssetText(props.selected?.input);
  const state = useCatalog();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  if (!props.selected) return <EmptyPanel>No examples are published for this version.</EmptyPanel>;
  const provenance = state.status === 'ready'
    ? state.catalog.documents.provenance.find((item) => item.id === props.selected?.fixtureProvenanceRef)
    : undefined;
  const finished = props.view.phase === 'completed' || props.view.phase === 'failed' || props.view.phase === 'timed-out';
  const showGzipHint = Boolean(
    props.canOptInGzip
    && !props.decompressGzip
    && props.localInput
    && (hasGzipExtension(props.localInput.filename) || props.localInput.isGzipMagic),
  );
  const singleIndexKind = portIndexKind(props.tool.inputs[0]?.semanticContractRef);
  const multiInputs = props.selected.inputs;
  const orderedPortNames = multiInputs
    ? [
        ...props.tool.inputs.map((port) => port.name).filter((name) => name in multiInputs),
        ...Object.keys(multiInputs).filter((name) => !props.tool.inputs.some((port) => port.name === name)).sort(),
      ]
    : [];
  return (
    <div className="space-y-8">
      <div className="grid gap-4 md:grid-cols-[minmax(0,1fr)_auto] md:items-end">
        <Field label="Example" htmlFor="example-select">
          <NativeSelect id="example-select" value={props.selected.id} onChange={(event) => props.onSelect(event.target.value)}>
            {props.examples.map((example) => <option key={example.id} value={example.id}>{example.label}</option>)}
          </NativeSelect>
        </Field>
        <Button type="button" variant="outline" onClick={props.onReset}>
          Reset example
        </Button>
      </div>

      {multiInputs ? (
        <Section
          title="Inputs"
          description={<>{props.selected.executableArtifactId ? 'Executable multi-input fixture.' : 'Recorded example. This site does not execute a tool for it.'} {provenance?.summary}</>}
        >
          <div className="space-y-4">
            {orderedPortNames.map((portName) => {
              const portDef = props.tool.inputs.find((port) => port.name === portName);
              const asset = multiInputs[portName];
              if (portDef?.variadic || Array.isArray(asset)) {
                const fixtureAssets = Array.isArray(asset) ? asset : [asset];
                return (
                  <VariadicPortInputCard
                    key={portName}
                    portName={portName}
                    portDef={portDef}
                    assets={fixtureAssets}
                    runnable={props.runnable}
                    busy={props.busy}
                    localFiles={props.localVariadicInputs[portName] ?? null}
                    localInputError={props.localInputErrors[portName] ?? null}
                    onAddFiles={(files) => props.onAddVariadicPortFiles(portName, files)}
                    onMoveFile={(index, delta) => props.onMoveVariadicPortFile(portName, index, delta)}
                    onSortFiles={() => props.onSortVariadicPortFiles(portName)}
                    onRemoveFile={(index) => props.onRemoveVariadicPortFile(portName, index)}
                    onClearLocalFiles={() => props.onClearLocalVariadicPortInput(portName)}
                  />
                );
              }
              const canOptInPortGzip = Boolean(
                props.canOptInGzip && portSupportsOptInGzip(portDef?.semanticContractRef),
              );
              return (
                <PortInputCard
                  key={portName}
                  portName={portName}
                  portDef={portDef}
                  toolId={props.tool.ref.id}
                  asset={asset}
                  runnable={props.runnable}
                  busy={props.busy}
                  localInput={props.localInputs[portName] ?? null}
                  localInputError={props.localInputErrors[portName] ?? null}
                  onUploadFile={(file) => props.onUploadPortFile(portName, file)}
                  onClearLocalInput={() => props.onClearLocalPortInput(portName)}
                  onApplySlice={(slice) => props.onApplyPortSlice(portName, slice)}
                  onClearSlice={() => props.onClearPortSlice(portName)}
                  canOptInGzip={canOptInPortGzip}
                  decompressGzip={Boolean(props.decompressGzipPorts[portName])}
                  onDecompressGzipChange={(checked) => props.onDecompressGzipPortChange(portName, checked)}
                />
              );
            })}
          </div>
        </Section>
      ) : props.selected.input ? (
        <Section
          title="Input"
          description={<>{props.selected.executableArtifactId ? 'Executable fixture.' : 'Recorded example. This site does not execute a tool for it.'} {provenance?.summary}</>}
        >
          {props.runnable ? (
            <div className="flex flex-wrap items-center gap-2">
              <input
                ref={fileInputRef}
                type="file"
                aria-label="Select local input file"
                className="hidden"
                accept=".fa,.fasta,.fna,.faa,.fq,.fastq,.bed,.vcf,.gff,.gff3,.gtf,.bam,.safetensors,.txt,.tsv,.csv,.gz,.bgz,.bgzf,application/gzip,text/plain"
                onChange={(event) => {
                  void props.onUploadFile(event.target.files?.[0]);
                  event.target.value = '';
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={props.busy}
                onClick={() => fileInputRef.current?.click()}
              >
                <FolderOpen /> Select file
              </Button>
              {props.localInput ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={props.busy}
                  onClick={props.onClearLocalInput}
                >
                  <RotateCcw /> Use catalog fixture
                </Button>
              ) : null}
              <span className="text-xs text-muted-foreground">Files stay on your machine (streaming modules chunk large files; non-streaming limit 5 MiB).</span>
            </div>
          ) : null}

          {props.localInputError ? (
            <p className="text-sm text-destructive">{props.localInputError}</p>
          ) : null}

          <div className="overflow-hidden rounded-lg border">
            {props.localInput ? (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
                  <span>
                    Local file: <Mono className="text-foreground">{props.localInput.filename}</Mono> · Size:{' '}
                    <Mono className="text-foreground">{formatByteCount(props.localInput.size)}</Mono>{' '}
                    ({props.localInput.size} bytes)
                  </span>
                </div>
                {props.localInput.isBinary ? (
                  <div data-testid="tool-binary-file-indicator" className="p-4 text-sm text-muted-foreground">
                    <p className="font-medium text-foreground">
                      Binary file loaded: <Mono>{props.localInput.filename}</Mono> ({formatByteCount(props.localInput.size)})
                    </p>
                    <p className="mt-1 text-xs text-muted-foreground">
                      Raw binary bytes are preserved unmodified (not decoded as UTF-8 text).
                    </p>
                  </div>
                ) : props.localInput.tooLargeForPreview ? (
                  <p className="p-4 text-sm text-muted-foreground">
                    Selected <Mono className="text-foreground">{formatByteCount(props.localInput.size)}</Mono> (kept as a local file handle; preview disabled above 1 MiB).
                  </p>
                ) : (
                  <pre className="max-h-72 overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{props.localInput.previewText}</pre>
                )}
              </>
            ) : (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
                  <span>Fixture size: <Mono className="text-foreground">{props.selected.input.bytes} bytes</Mono>. SHA-256 <Hash value={props.selected.input.sha256} /></span>
                  {props.selected.input.redistribution === 'allowed' ? (
                    <a className="inline-flex items-center gap-1 font-medium text-foreground underline-offset-4 hover:underline" href={catalogAssetUrl(props.selected.input.path)} download>
                      <Download className="size-3.5" /> Download fixture
                    </a>
                  ) : null}
                </div>
                <pre className="max-h-72 overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{preview}</pre>
              </>
            )}
          </div>
          {!props.localInput && props.selected.input.redistribution !== 'allowed' ? <p className="text-sm text-muted-foreground">Public distribution is disabled until redistribution is reviewed.</p> : null}

          {props.runnable && props.localInput && singleIndexKind ? (
            <RegionSlicePanel
              kind={singleIndexKind}
              sourceFile={props.localInput.originalFile ?? props.localInput.file}
              activeSlice={props.localInput.regionSlice}
              disabled={props.busy}
              testIdPrefix="tool-region-slice"
              onSliceApplied={props.onApplyLocalSlice}
              onSliceCleared={props.onClearLocalSlice}
            />
          ) : null}

          {props.canOptInGzip ? (
            <div className="flex items-start gap-2.5 rounded-lg border bg-muted/20 p-3">
              <Checkbox
                id="tool-decompress-gzip"
                checked={props.decompressGzip}
                disabled={props.busy}
                onCheckedChange={(checked) => props.onDecompressGzipChange(checked === true)}
              />
              <div className="space-y-1 text-sm leading-snug">
                <label htmlFor="tool-decompress-gzip" className="cursor-pointer font-medium">
                  Input is gzip / BGZF (decompress first with <Mono>moonwater.gzip-decompress</Mono>)
                </label>
                <p className="text-xs text-muted-foreground">
                  Explicit opt-in only. Runs the verified <Mono>moonwater.gzip-decompress</Mono> WASM module in the isolated worker before executing <Mono>{props.tool.ref.id}</Mono>.
                </p>
              </div>
            </div>
          ) : null}

          {showGzipHint && props.localInput ? (
            <p data-testid="tool-gzip-hint" className="rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
              This file appears to be gzip/BGZF-compressed (<Mono>{props.localInput.filename}</Mono>). Moonwater never auto-decompresses silently — check the gzip / BGZF option above to decompress it first.
            </p>
          ) : null}
        </Section>
      ) : null}

      {props.schema ? (
        <Section title="Parameters">
          <ParameterForm schema={props.schema} config={props.config} resetKey={props.selected.id} onChange={props.onChange} onInvalid={props.onInvalid} />
          <p className="text-xs text-muted-foreground">Execution timeout for this example: <Mono>{props.budget / 1000} seconds</Mono>. This is not a scientific parameter.</p>
          {props.expectation?.kind === 'not-applicable' ? (
            <Alert variant="warning">
              <AlertTriangle />
              <AlertDescription className="text-foreground">Comparison not applicable. {props.expectation.summary}</AlertDescription>
            </Alert>
          ) : null}
        </Section>
      ) : null}

      {(() => {
        const inputPorts = multiInputs
          ? Object.fromEntries(
              orderedPortNames.map((portName): [string, string | string[]] => {
                const variadicLocal = props.localVariadicInputs[portName];
                if (variadicLocal && variadicLocal.length > 0) {
                  return [portName, variadicLocal.map((item) => item.filename)];
                }
                const asset = multiInputs[portName];
                if (Array.isArray(asset)) {
                  return [portName, asset.map((item, idx) => item.path.split('/').pop() ?? `${portName}-${idx + 1}`)];
                }
                return [
                  portName,
                  props.localInputs[portName]?.filename ?? asset.path.split('/').pop() ?? portName,
                ];
              }),
            )
          : undefined;
        const selectedDecompress = multiInputs && props.canOptInGzip
          ? Object.entries(props.decompressGzipPorts)
              .filter(([, checked]) => checked)
              .map(([portName]) => portName)
              .sort()
          : undefined;
        const cliCommand = buildToolCliCommand({
          toolId: props.tool.ref.id,
          version: props.tool.ref.version,
          config: props.config,
          inputPorts,
          inputFilename: !multiInputs
            ? (props.localInput?.filename ?? props.selected?.input?.path.split('/').pop())
            : undefined,
          decompressGzip: !multiInputs && props.canOptInGzip && props.decompressGzip,
          decompressPorts: selectedDecompress,
          outputFilename: suggestedOutputFilename(props.tool, props.selected),
          receiptFilename: 'receipt.json',
        });
        return <CliCommandSnippet command={cliCommand} />;
      })()}

      <Section title="Observed output">
        {props.view.phase === 'completed' && props.view.streamedOutputFilename ? (
          <div
            data-testid="streamed-output-summary"
            className="flex flex-wrap items-center gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
          >
            <StatusBadge kind={props.view.comparison?.status === 'passed' ? 'pass' : 'quiet'}>disk</StatusBadge>
            <span className="text-foreground">
              Streamed <Mono>{formatByteCount(props.view.streamedOutputBytes ?? 0)}</Mono> directly to{' '}
              <Mono>{props.view.streamedOutputFilename}</Mono> ·{' '}
              {props.view.comparison?.status === 'passed' ? 'SHA-256 verified' : 'SHA-256 computed'}
              {props.view.outputSha256 ? <> (<Hash value={props.view.outputSha256} />)</> : null}
            </span>
          </div>
        ) : null}
        {props.view.streaming ? (
          <div
            data-testid="tool-streaming-status"
            className="space-y-2 rounded-lg border bg-muted/30 px-3 py-2.5 text-xs text-muted-foreground"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <Badge variant="secondary" className="font-mono text-[0.7rem]">
                  {formatStreamingBadge(props.view.streaming.chunkBytes)}
                </Badge>
                <span className="text-foreground">
                  port <Mono>{props.view.streaming.port}</Mono>
                  {props.view.streaming.itemCount !== undefined && props.view.streaming.itemIndex !== undefined
                    ? <> · file <Mono>{props.view.streaming.itemIndex + 1} / {props.view.streaming.itemCount}</Mono></>
                    : null}
                  {' · '}
                  <Mono>{formatByteCount(props.view.streaming.bytesProcessed)}</Mono>
                  {' / '}
                  <Mono>{formatByteCount(props.view.streaming.totalBytes)}</Mono>
                  {props.view.streaming.totalBytes > 0
                    ? ` (${Math.min(100, Math.round((props.view.streaming.bytesProcessed / props.view.streaming.totalBytes) * 100))}%)`
                    : ''}
                </span>
              </div>
            </div>
            {props.view.streaming.active && props.view.streaming.totalBytes > 0 ? (
              <div
                role="progressbar"
                aria-label={`Streaming progress for port ${props.view.streaming.port}`}
                aria-valuemin={0}
                aria-valuemax={props.view.streaming.totalBytes}
                aria-valuenow={props.view.streaming.bytesProcessed}
                className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
              >
                <div
                  className="h-full bg-foreground transition-[width] duration-150"
                  style={{
                    width: `${Math.min(100, Math.round((props.view.streaming.bytesProcessed / props.view.streaming.totalBytes) * 100))}%`,
                  }}
                />
              </div>
            ) : null}
            <p className="text-[0.7rem] text-muted-foreground">{props.view.streaming.note}</p>
          </div>
        ) : null}
        {props.view.decompression ? (
          <div
            data-testid="tool-gzip-decompression-notice"
            className="flex flex-wrap items-center gap-2 rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground"
          >
            <StatusBadge kind="pass">gzip</StatusBadge>
            <span className="text-foreground">{formatGzipDecompressionNotice(props.view.decompression)}</span>
          </div>
        ) : null}
        {(() => {
          if (
            props.view.phase !== 'completed'
            || props.view.previewTruncated
            || !props.view.outputSha256
          ) {
            return null;
          }
          const parsed = tryParseJsonObject(props.view.preview);
          if (!parsed) return null;
          const qcInputFilenames: Record<string, string> = multiInputs
            ? Object.fromEntries(
                orderedPortNames.map((portName) => {
                  const variadicLocal = props.localVariadicInputs[portName];
                  if (variadicLocal && variadicLocal.length > 0) {
                    return [portName, variadicLocal.map((item) => item.filename).join(', ')];
                  }
                  const asset = multiInputs[portName];
                  if (Array.isArray(asset)) {
                    return [portName, asset.map((item) => item.path.split('/').pop() ?? portName).join(', ')];
                  }
                  return [
                    portName,
                    props.localInputs[portName]?.filename ?? asset.path.split('/').pop() ?? portName,
                  ];
                }),
              )
            : props.selected?.input
              ? {
                  [props.tool.inputs[0]?.name ?? 'input']:
                    props.localInput?.filename ?? props.selected.input.path.split('/').pop() ?? 'input',
                }
              : {};
          const qcSummary = extractQcSummary({
            toolId: props.tool.ref.id,
            toolVersion: props.tool.ref.version,
            outputJson: parsed,
            inputFilenames: qcInputFilenames,
            outputSha256: props.view.outputSha256,
          });
          return qcSummary ? <QcSummaryCard summary={qcSummary} /> : null;
        })()}
        {props.view.previewTruncated ? <p className="text-sm text-muted-foreground">Preview truncated to 1 MiB. The comparison used the full output.</p> : null}
        <CodeBlock aria-label="Observed output" className="min-h-24 whitespace-pre-wrap break-all">{props.view.preview || <span className="text-muted-foreground">No output yet.</span>}</CodeBlock>
        {props.view.comparison?.status === 'failed' ? (
          <div className="space-y-3">
            <p className="flex items-center gap-2 text-sm font-medium"><StatusBadge kind="fail">fail</StatusBadge> Comparison failed</p>
            <div className="rounded-lg border">
              <Table>
                <caption className="sr-only">Comparison failed</caption>
                <TableHeader><TableRow className="hover:bg-transparent"><TableHead>Path</TableHead><TableHead>Expected</TableHead><TableHead>Observed</TableHead></TableRow></TableHeader>
                <TableBody>
                  {props.view.comparison.differences.map((diff) => (
                    <TableRow key={diff.path}>
                      <TableCell className="font-mono text-[0.8125rem]">{diff.path}</TableCell>
                      <TableCell className="font-mono text-[0.8125rem]">{diff.expected}</TableCell>
                      <TableCell className="font-mono text-[0.8125rem]">{diff.observed}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
            {props.view.comparison.truncated ? <p className="text-sm text-muted-foreground">Difference list truncated.</p> : null}
          </div>
        ) : null}
        {props.view.comparison && props.view.comparison.status !== 'failed' ? (
          <p className="flex items-center gap-2 text-sm">
            <StatusBadge kind={props.view.comparison.status === 'passed' ? 'pass' : 'skip'}>
              {props.view.comparison.status === 'passed' ? 'pass' : 'skip'}
            </StatusBadge>
            {props.view.comparison.summary}
          </p>
        ) : null}
        {finished ? (
          <div className="flex flex-wrap items-center gap-2">
            {props.view.phase === 'completed'
              && props.view.receiptTool
              && props.view.receiptConfig
              && props.view.receiptInputDigests
              && props.view.receiptOutputDigest ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    if (
                      !props.view.receiptTool
                      || !props.view.receiptConfig
                      || !props.view.receiptInputDigests
                      || !props.view.receiptOutputDigest
                    ) {
                      return;
                    }
                    const receiptJson = buildToolReceipt({
                      tool: props.view.receiptTool,
                      config: props.view.receiptConfig,
                      decompress: props.view.receiptDecompress ?? null,
                      inputs: props.view.receiptInputDigests,
                      output: props.view.receiptOutputDigest,
                    });
                    downloadBytes(
                      `${props.tool.ref.id}-${props.selected?.id ?? 'run'}.receipt.json`,
                      new TextEncoder().encode(receiptJson),
                      'application/json',
                    );
                  }}
                >
                  <Download /> Download receipt (.json)
                </Button>
              ) : null}
            {props.view.phase === 'completed' && props.view.outputBlob ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                onClick={() => {
                  if (!props.view.outputBlob) return;
                  downloadBlob(`${props.tool.ref.id}-${props.selected?.id ?? 'run'}.out`, props.view.outputBlob);
                }}
              >
                <Download /> Download streamed output
              </Button>
            ) : null}
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => downloadJson(`browser-run-${props.selected?.id}.json`, {
                provenance: 'browser-observed',
                doesNotReplacePublisherEvidence: true,
                snapshotId: props.view.snapshotId,
                tool: props.tool.ref,
                exampleId: props.selected?.id,
                artifactSha256: props.view.artifactSha256,
                fixtureSha256: props.view.fixtureSha256,
                configSha256: props.view.configSha256,
                outputSha256: props.view.outputSha256,
                decompression: props.view.decompression ?? null,
                configCanonical: canonicalJson(props.config),
                comparison: props.view.comparison ?? null,
                preview: props.view.preview,
                previewTruncated: props.view.previewTruncated,
                limitations: [
                  'Browser-observed result. It does not replace publisher evidence.',
                  'The execution worker is not a general security sandbox.',
                  'This run is not a published benchmark.',
                ],
              })}
            >
              <Download /> Export browser run report
            </Button>
          </div>
        ) : null}
      </Section>

      {props.runnable ? (
        <VerifyReceiptSection key={props.selected.id} view={props.view} />
      ) : null}
    </div>
  );
}

type VerifyReceiptState =
  | { status: 'idle' }
  | { status: 'invalid'; error: string }
  | { status: 'checked'; result: ReceiptVerificationResult; toolLabel: string; outputSha256: string };

function VerifyReceiptSection({ view }: { view: ReturnType<typeof useWorkbench>['view'] }) {
  const [open, setOpen] = useState(false);
  const [receiptText, setReceiptText] = useState('');
  const [checkState, setCheckState] = useState<VerifyReceiptState>({ status: 'idle' });
  const [loadError, setLoadError] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const hasCompletedRun = Boolean(
    view.phase === 'completed'
    && view.receiptTool
    && view.receiptConfig
    && view.receiptInputDigests
    && view.receiptOutputDigest,
  );

  const runSignature = `${view.phase}:${view.outputSha256 ?? ''}:${view.fixtureSha256 ?? ''}:${view.configSha256 ?? ''}`;
  const [checkedRunSignature, setCheckedRunSignature] = useState(runSignature);
  if (checkedRunSignature !== runSignature) {
    setCheckedRunSignature(runSignature);
    setCheckState({ status: 'idle' });
  }

  async function handleReceiptFileUpload(file: File | undefined) {
    if (!file) return;
    if (file.size > 1024 * 1024) {
      setLoadError(`Receipt file "${file.name}" exceeds the 1 MiB receipt limit.`);
      return;
    }
    try {
      const text = await file.text();
      setReceiptText(text);
      setLoadError(null);
      setCheckState({ status: 'idle' });
    } catch {
      setLoadError(`Could not read receipt file "${file.name}".`);
    }
  }

  function handleVerify() {
    if (
      !view.receiptTool
      || !view.receiptConfig
      || !view.receiptInputDigests
      || !view.receiptOutputDigest
    ) {
      return;
    }
    const parsed = parseReceiptJson(receiptText);
    if (!parsed.ok) {
      setCheckState({ status: 'invalid', error: parsed.error });
      return;
    }
    const result = compareReceiptVerification(
      parsed.receipt,
      view.receiptInputDigests,
      view.receiptOutputDigest,
      undefined,
      {
        tool: view.receiptTool,
        config: view.receiptConfig,
        decompress: view.receiptDecompress ?? null,
      },
    );
    setCheckState({
      status: 'checked',
      result,
      toolLabel: `${parsed.receipt.tool.id}@${parsed.receipt.tool.version}`,
      outputSha256: parsed.receipt.output.sha256,
    });
  }

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="rounded-lg border">
      <div className="flex items-center justify-between px-4 py-2.5">
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" size="sm" className="-ml-2">
            <ShieldCheck /> {open ? 'Hide verify receipt' : 'Verify receipt'}
          </Button>
        </CollapsibleTrigger>
        <span className="text-xs text-muted-foreground">ADR-0008 offline verification (zero upload)</span>
      </div>
      <CollapsibleContent className="space-y-4 border-t px-4 py-4">
        <p className="text-xs leading-5 text-muted-foreground">
          Load or paste a <Mono>schemaVersion: &quot;1&quot;</Mono> receipt generated by the <Mono>moonwater</Mono> CLI or <Mono>moonwater.dev</Mono> to compare its tool identity, scientific configuration, input digests, and output SHA-256 locally against the current browser run.
        </p>

        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={fileInputRef}
            type="file"
            aria-label="Select receipt JSON file"
            className="hidden"
            accept=".json,application/json"
            onChange={(event) => {
              void handleReceiptFileUpload(event.target.files?.[0]);
              event.target.value = '';
            }}
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => fileInputRef.current?.click()}
          >
            <FolderOpen /> Select receipt file
          </Button>
          {receiptText.length > 0 ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => {
                setReceiptText('');
                setLoadError(null);
                setCheckState({ status: 'idle' });
              }}
            >
              Clear
            </Button>
          ) : null}
        </div>

        {loadError ? <p className="text-sm text-destructive">{loadError}</p> : null}

        <textarea
          aria-label="Receipt JSON"
          rows={5}
          value={receiptText}
          onChange={(event) => {
            setReceiptText(event.target.value);
            setCheckState({ status: 'idle' });
          }}
          placeholder='{"config":{...},"decompress":null,"inputs":{...},"kind":"tool","moonwaterVersion":"1.7.0","output":{"bytes":0,"sha256":"..."},"schemaVersion":"1","tool":{"id":"...","version":"1.0.0"}}'
          className="w-full rounded-md border border-input bg-transparent p-3 font-mono text-xs leading-relaxed shadow-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
        />

        <div className="flex flex-wrap items-center gap-3">
          <Button
            type="button"
            size="sm"
            disabled={!hasCompletedRun || receiptText.trim().length === 0}
            onClick={handleVerify}
          >
            <ShieldCheck /> Verify against current run
          </Button>
          {!hasCompletedRun ? (
            <span className="text-xs text-muted-foreground">
              Run the example first so local input and recomputed WASM output digests are available.
            </span>
          ) : null}
        </div>

        {checkState.status === 'invalid' ? (
          <div data-testid="receipt-verification-result" className="space-y-1.5 rounded-lg border border-destructive/40 bg-destructive/5 p-3 text-sm">
            <p className="flex items-center gap-2 font-medium">
              <StatusBadge kind="fail">fail</StatusBadge> Receipt invalid
            </p>
            <p className="text-xs text-muted-foreground">{checkState.error}</p>
          </div>
        ) : null}

        {checkState.status === 'checked' && checkState.result.verified ? (
          <div data-testid="receipt-verification-result" className="space-y-1.5 rounded-lg border bg-muted/30 p-3 text-sm">
            <p className="flex items-center gap-2 font-medium">
              <StatusBadge kind="pass">pass</StatusBadge> Receipt verified
            </p>
            <p className="text-xs text-muted-foreground">
              Tool <Mono className="text-foreground">{checkState.toolLabel}</Mono>, configuration, raw inputs, and recomputed WASM output all match SHA-256 <Hash value={checkState.outputSha256} />.
            </p>
          </div>
        ) : null}

        {checkState.status === 'checked' && !checkState.result.verified ? (
          <div data-testid="receipt-verification-result" className="space-y-2 rounded-lg border border-destructive/40 bg-destructive/5 p-3 text-sm">
            <p className="flex items-center gap-2 font-medium">
              <StatusBadge kind="fail">fail</StatusBadge> Receipt mismatch
            </p>
            <ul className="list-disc space-y-1 pl-5 font-mono text-xs text-foreground">
              {checkState.result.mismatches.map((mismatch) => (
                <li key={mismatch} className="break-all">{mismatch}</li>
              ))}
            </ul>
          </div>
        ) : null}
      </CollapsibleContent>
    </Collapsible>
  );
}

function PortInputCard(props: {
  portName: string;
  portDef: Port | undefined;
  toolId: string;
  asset: Asset;
  runnable: boolean;
  busy: boolean;
  localInput: UploadedToolInput | null;
  localInputError: string | null;
  onUploadFile: (file: File | undefined) => Promise<void>;
  onClearLocalInput: () => void;
  onApplySlice: (slice: LocalRegionSliceResult) => Promise<void>;
  onClearSlice: () => Promise<void>;
  canOptInGzip: boolean;
  decompressGzip: boolean;
  onDecompressGzipChange: (checked: boolean) => void;
}) {
  const preview = useAssetText(props.asset);
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const indexKind = portIndexKind(props.portDef?.semanticContractRef);
  const showPortGzipHint = Boolean(
    props.canOptInGzip
    && !props.decompressGzip
    && props.localInput
    && (hasGzipExtension(props.localInput.filename) || props.localInput.isGzipMagic),
  );
  return (
    <div data-testid={`tool-input-port-${props.portName}`} className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="muted" className="font-mono text-xs">port {props.portName}</Badge>
          {props.portDef ? (
            <span className="font-mono text-xs text-muted-foreground">
              {props.portDef.type.id} v{props.portDef.type.version}
            </span>
          ) : null}
        </div>
        {props.runnable ? (
          <div className="flex flex-wrap items-center gap-2">
            <input
              ref={fileInputRef}
              type="file"
              aria-label={`Select local file for port ${props.portName}`}
              className="hidden"
              accept=".bed,.vcf,.gff,.gff3,.gtf,.bam,.txt,.tsv,.csv,.fa,.fasta,.fq,.fastq,.gz,.bgz,.bgzf,text/plain"
              onChange={(event) => {
                void props.onUploadFile(event.target.files?.[0]);
                event.target.value = '';
              }}
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={props.busy}
              onClick={() => fileInputRef.current?.click()}
            >
              <FolderOpen /> Select file ({props.portName})
            </Button>
            {props.localInput ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={props.busy}
                onClick={props.onClearLocalInput}
              >
                <RotateCcw /> Use catalog fixture
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      {props.localInputError ? (
        <p className="text-sm text-destructive">{props.localInputError}</p>
      ) : null}

      <div className="overflow-hidden rounded-lg border">
        {props.localInput ? (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
              <span>
                Local file: <Mono className="text-foreground">{props.localInput.filename}</Mono> · Size:{' '}
                <Mono className="text-foreground">{formatByteCount(props.localInput.size)}</Mono>{' '}
                ({props.localInput.size} bytes)
              </span>
            </div>
            {props.localInput.isBinary ? (
              <div className="p-4 text-sm text-muted-foreground">
                <p className="font-medium text-foreground">
                  Binary file loaded: <Mono>{props.localInput.filename}</Mono> ({formatByteCount(props.localInput.size)})
                </p>
                <p className="mt-1 text-xs text-muted-foreground">
                  Raw binary bytes are preserved unmodified (not decoded as UTF-8 text).
                </p>
              </div>
            ) : props.localInput.tooLargeForPreview ? (
              <p className="p-4 text-sm text-muted-foreground">
                Selected <Mono className="text-foreground">{formatByteCount(props.localInput.size)}</Mono> (kept as a local file handle; preview disabled above 1 MiB).
              </p>
            ) : (
              <pre aria-label={`Input preview for port ${props.portName}`} className="max-h-56 overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{props.localInput.previewText}</pre>
            )}
          </>
        ) : (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
              <span>Fixture size: <Mono className="text-foreground">{props.asset.bytes} bytes</Mono>. SHA-256 <Hash value={props.asset.sha256} /></span>
              {props.asset.redistribution === 'allowed' ? (
                <a className="inline-flex items-center gap-1 font-medium text-foreground underline-offset-4 hover:underline" href={catalogAssetUrl(props.asset.path)} download>
                  <Download className="size-3.5" /> Download fixture
                </a>
              ) : null}
            </div>
            <pre aria-label={`Input preview for port ${props.portName}`} className="max-h-56 overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{preview}</pre>
          </>
        )}
      </div>

      {props.runnable && props.localInput && indexKind ? (
        <RegionSlicePanel
          kind={indexKind}
          sourceFile={props.localInput.originalFile ?? props.localInput.file}
          activeSlice={props.localInput.regionSlice}
          disabled={props.busy}
          portLabel={props.portName}
          testIdPrefix={`port-region-slice-${props.portName}`}
          onSliceApplied={props.onApplySlice}
          onSliceCleared={props.onClearSlice}
        />
      ) : null}

      {props.canOptInGzip ? (
        <div className="flex items-start gap-2.5 rounded-lg border bg-muted/20 p-2.5">
          <Checkbox
            id={`port-decompress-gzip-${props.portName}`}
            checked={props.decompressGzip}
            disabled={props.busy}
            onCheckedChange={(checked) => props.onDecompressGzipChange(checked === true)}
          />
          <div className="space-y-0.5 text-xs leading-snug">
            <label htmlFor={`port-decompress-gzip-${props.portName}`} className="cursor-pointer font-medium">
              Port <Mono>{props.portName}</Mono> is gzip / BGZF (stream-decompress with <Mono>moonwater.gzip-decompress</Mono>)
            </label>
            <p className="text-muted-foreground">
              Explicit opt-in per port. Streams through <Mono>moonwater.gzip-decompress</Mono> into <Mono>{props.toolId}</Mono> locally with zero uploads.
            </p>
          </div>
        </div>
      ) : null}

      {showPortGzipHint && props.localInput ? (
        <p data-testid={`port-gzip-hint-${props.portName}`} className="rounded-lg border bg-muted/30 px-3 py-2 text-xs text-muted-foreground">
          Port <Mono>{props.portName}</Mono> appears to be gzip/BGZF-compressed (<Mono>{props.localInput.filename}</Mono>). Moonwater never auto-decompresses silently — check the option above to stream-decompress it.
        </p>
      ) : null}
    </div>
  );
}

function VariadicPortInputCard(props: {
  portName: string;
  portDef: Port | undefined;
  assets: readonly Asset[];
  runnable: boolean;
  busy: boolean;
  localFiles: UploadedToolInput[] | null;
  localInputError: string | null;
  onAddFiles: (files: FileList | null) => Promise<void>;
  onMoveFile: (index: number, delta: -1 | 1) => void;
  onSortFiles: () => void;
  onRemoveFile: (index: number) => void;
  onClearLocalFiles: () => void;
}) {
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const localTotalBytes = props.localFiles
    ? props.localFiles.reduce((sum, item) => sum + item.size, 0)
    : 0;
  const fixtureTotalBytes = props.assets.reduce((sum, item) => sum + item.bytes, 0);

  return (
    <div data-testid={`tool-input-port-${props.portName}`} className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="muted" className="font-mono text-xs">port {props.portName}</Badge>
          <Badge variant="secondary" className="font-mono text-[0.7rem]">variadic · ordered</Badge>
          {props.portDef ? (
            <span className="font-mono text-xs text-muted-foreground">
              {props.portDef.type.id} v{props.portDef.type.version}
            </span>
          ) : null}
        </div>
        {props.runnable ? (
          <div className="flex flex-wrap items-center gap-2">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              aria-label={`Select local files for variadic port ${props.portName}`}
              className="hidden"
              accept=".bam,.bgz,.bgzf,.bcf,.bed,.vcf,.gff,.gff3,.gtf,.txt,.tsv,.csv,.fa,.fasta,.fq,.fastq,.gz"
              onChange={(event) => {
                void props.onAddFiles(event.target.files);
                event.target.value = '';
              }}
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={props.busy}
              onClick={() => fileInputRef.current?.click()}
            >
              <FolderOpen /> {props.localFiles ? `Add files (${props.portName})` : `Select files (${props.portName})`}
            </Button>
            {props.localFiles && props.localFiles.length > 1 ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={props.busy}
                onClick={props.onSortFiles}
              >
                <ArrowUpDown /> Sort A–Z
              </Button>
            ) : null}
            {props.localFiles ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={props.busy}
                onClick={props.onClearLocalFiles}
              >
                <RotateCcw /> Use catalog fixtures
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>

      {props.localInputError ? (
        <p className="text-sm text-destructive">{props.localInputError}</p>
      ) : null}

      <div className="overflow-hidden rounded-lg border">
        {props.localFiles && props.localFiles.length > 0 ? (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
              <span>
                Local ordered list: <Mono className="text-foreground">{props.localFiles.length} file{props.localFiles.length === 1 ? '' : 's'}</Mono> · Total:{' '}
                <Mono className="text-foreground">{formatByteCount(localTotalBytes)}</Mono> ({localTotalBytes} bytes)
              </span>
              <span>Streamed sequentially via <Mono>File.slice()</Mono> (header taken from file #1)</span>
            </div>
            <ol className="divide-y text-xs">
              {props.localFiles.map((item, idx) => (
                <li
                  key={`${item.filename}-${item.size}-${idx}`}
                  className="flex flex-wrap items-center justify-between gap-2 px-4 py-2"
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
                      disabled={props.busy || idx === 0}
                      onClick={() => props.onMoveFile(idx, -1)}
                    >
                      <ArrowUp className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2"
                      aria-label={`Move ${item.filename} down`}
                      disabled={props.busy || idx === (props.localFiles?.length ?? 1) - 1}
                      onClick={() => props.onMoveFile(idx, 1)}
                    >
                      <ArrowDown className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2"
                      aria-label={`Remove ${item.filename}`}
                      disabled={props.busy}
                      onClick={() => props.onRemoveFile(idx)}
                    >
                      <X className="size-3.5" />
                    </Button>
                  </div>
                </li>
              ))}
            </ol>
          </>
        ) : (
          <>
            <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
              <span>
                Catalog fixtures: <Mono className="text-foreground">{props.assets.length} file{props.assets.length === 1 ? '' : 's'}</Mono> · Total:{' '}
                <Mono className="text-foreground">{formatByteCount(fixtureTotalBytes)}</Mono> ({fixtureTotalBytes} bytes)
              </span>
              <span>Select multiple local files to concatenate your own batches in exact order.</span>
            </div>
            <ol className="divide-y text-xs">
              {props.assets.map((asset, idx) => (
                <li
                  key={`${asset.path}-${idx}`}
                  className="flex flex-wrap items-center justify-between gap-2 px-4 py-2"
                >
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="w-6 shrink-0 font-mono text-muted-foreground">{idx + 1}.</span>
                    <Mono className="text-foreground">{asset.path.split('/').pop() ?? asset.path}</Mono>
                    <span className="text-muted-foreground">
                      <Mono>{asset.bytes} bytes</Mono> · SHA-256 <Hash value={asset.sha256} />
                    </span>
                  </div>
                  {asset.redistribution === 'allowed' ? (
                    <a
                      className="inline-flex items-center gap-1 font-medium text-foreground underline-offset-4 hover:underline"
                      href={catalogAssetUrl(asset.path)}
                      download
                    >
                      <Download className="size-3.5" /> Download
                    </a>
                  ) : null}
                </li>
              ))}
            </ol>
          </>
        )}
      </div>
    </div>
  );
}

function EmptyPanel({ children }: { children: ReactNode }) {
  return <div className="rounded-lg border border-dashed p-8 text-center text-sm text-muted-foreground">{children}</div>;
}

function ToolVerificationLayers({ layers, records, oracleNote, differentialNote }: { layers: ToolLayers; records: number; oracleNote: string; differentialNote?: string }) {
  const notes: Record<string, string | undefined> = {
    tests: `${layers.unitTests} Rust tests in the tool and its WebAssembly wrapper, run in CI on every change. ${records} published golden ${records === 1 ? 'record' : 'records'}.`,
    oracle: layers.oracle ? `${oracleNote}.` : 'No independent oracle script yet.',
    cross: layers.crossCheck.length
      ? `${differentialNote ? `${differentialNote}. ` : ''}Run by hand; last run ${LAST_RUN.recordedOn}.`
      : 'Not compared with an established tool by any script in the repository.',
    fuzz: layers.fuzzed ? `Seeded random inputs through Moonwater and ${layers.crossCheck.join(', ')}; ${LAST_RUN.fuzz.divergences} divergences in the last run.` : 'Not fuzzed.',
    proof: layers.proved ? 'Lean 4 proofs of the specification (below). They prove the specification, not the Rust code.' : 'No proof.',
  };
  return (
    <ol className="divide-y border-t" data-testid="tool-verification-layers">
      {LAYERS.map((layer, index) => (
        <li key={layer.id} className="grid gap-1 py-2.5 text-sm sm:grid-cols-[11rem_minmax(0,1fr)] sm:gap-4">
          <span className="flex items-center gap-2">
            <span aria-hidden="true" className={layers.has[layer.id] ? 'size-2.5 rounded-[2px] bg-foreground' : 'size-2.5 rounded-[2px] bg-[var(--faint)]'} />
            <span className="mw-num text-xs text-muted-foreground">{String(index + 1).padStart(2, '0')}</span>
            <span className={layers.has[layer.id] ? 'font-medium' : 'text-muted-foreground'}>{layer.title}</span>
            <span className="sr-only">{layers.has[layer.id] ? ': yes' : ': no'}</span>
          </span>
          <span className="text-xs leading-5 text-muted-foreground">
            {notes[layer.id]}
            {layer.id === 'oracle' && layers.oracle ? (
              <> <a className="text-foreground underline underline-offset-4" href={githubBlobUrl(layers.oracle)}>Script</a></>
            ) : null}
            {layer.id === 'cross' && layers.crossCheck.length ? (
              <> <a className="text-foreground underline underline-offset-4" href={githubTreeUrl(LAST_RUN.recordDir)}>Records</a></>
            ) : null}
          </span>
        </li>
      ))}
    </ol>
  );
}

function ValidationPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const records = state.catalog.snapshot.evidence.filter((item) => tool.evidenceIds.includes(item.id));
  const hasFormalProof = Boolean(formalProofForTool(tool.ref.id));
  const profile = verificationProfileForTool(tool.ref.id);
  const layers = toolLayers(tool.ref.id);
  if (records.length === 0 && !hasFormalProof && !profile) {
    return <EmptyPanel>No evidence records are published for this version. Component conformance: not tested. Scientific validation: not provided.</EmptyPanel>;
  }
  return (
    <div className="space-y-6">
      <p className="max-w-3xl text-sm text-muted-foreground">
        Passing component checks, differential suites, or formal specification proofs is not universal correctness,
        clinical suitability, or scientific validation of a workflow.{' '}
        <Link to="/about/validation" className="text-foreground underline underline-offset-4">
          Read the full Validation &amp; Standards framework
        </Link>
        .
      </p>

      {profile ? (
        <section
          data-testid="tool-verification-profile"
          aria-labelledby="tool-verification-profile-heading"
          className="space-y-4 rounded-lg border bg-muted/20 p-4"
        >
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div className="space-y-1">
              <h2
                id="tool-verification-profile-heading"
                className="flex items-center gap-2 text-sm font-semibold text-foreground"
              >
                <ShieldCheck className="size-4 text-muted-foreground" />
                Verification &amp; Standards Profile
              </h2>
              <p className="text-xs text-muted-foreground">
                Governing standards and automated Tier 2 verification layers for <Mono>{tool.ref.id}</Mono>.
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              {profile.standards.map((std) => (
                <Badge key={std} variant="outline" className="font-mono text-[0.7rem] font-normal">
                  {std}
                </Badge>
              ))}
            </div>
          </div>

          {layers ? <ToolVerificationLayers layers={layers} records={records.length} oracleNote={profile.oracle} differentialNote={profile.differential?.summary} /> : null}

          <dl className="grid gap-3 border-t pt-3 text-sm sm:grid-cols-2">
            <div className="space-y-1">
              <dt className="flex items-center justify-between gap-2 text-xs font-medium text-muted-foreground">
                <span>Streaming WASM chunk-invariance</span>
                <StatusBadge kind={profile.streamingInvariant ? 'pass' : 'quiet'}>
                  {profile.streamingInvariant ? '1 B–64 KiB verified' : 'Buffered ABI'}
                </StatusBadge>
              </dt>
              <dd className="text-xs leading-5 text-foreground/90">
                {profile.streamingInvariant
                  ? 'Supports moonwater-stream-v1; verified byte-identical across 1 B, 7 B, 67 B, and single-shot chunks with zero traps.'
                  : 'Executes via bounded buffered WASM ABI (moonwater-abi-v1/v2) with 0 host imports.'}
              </dd>
            </div>

            <div className="space-y-1">
              <dt className="flex items-center justify-between gap-2 text-xs font-medium text-muted-foreground">
                <span>Provenance receipt hashing</span>
                <StatusBadge kind="pass">NIST FIPS 180-4</StatusBadge>
              </dt>
              <dd className="text-xs leading-5 text-foreground/90">
                ADR-0008 SHA-256 receipts verified against official NIST FIPS 180-4 vectors and SHAVS §6.4 Monte Carlo
                checkpoints (CLI + browser SDK).
              </dd>
            </div>

            <div className="space-y-1 sm:col-span-2">
              <dt className="flex items-center justify-between gap-2 text-xs font-medium text-muted-foreground">
                <span>Tier 3 clinical / biological validation</span>
                <StatusBadge kind="warn">Not provided</StatusBadge>
              </dt>
              <dd className="text-xs leading-5 text-muted-foreground">
                Owned by the laboratory or clinical study (e.g., local Performance Qualification against NIST GIAB /
                SEQC2 controls).
              </dd>
            </div>
          </dl>
        </section>
      ) : null}

      {hasFormalProof ? <ToolFormalProofCard toolId={tool.ref.id} /> : null}

      {records.length === 0 ? (
        <EmptyPanel>No component conformance evidence records are published for this version. Component conformance: not tested. Scientific validation: not provided.</EmptyPanel>
      ) : (
        <section className="space-y-4">
          <div className="space-y-1">
            <SectionHeading>Published Golden Evidence Records</SectionHeading>
            <p className="text-xs text-muted-foreground">
              Cryptographic SHA-256 audit trail binding each published fixture, canonical configuration, expected
              output, and compiled WASM artifact.
            </p>
          </div>
          <div className="space-y-4">
            {records.map((item) => (
              <article key={item.id} className="space-y-4 rounded-lg border p-4">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="flex items-center gap-2 font-mono text-sm font-medium"><FlaskConical className="size-4 text-muted-foreground" />{item.id}</h3>
                  <p className="text-sm">Component conformance: <StatusBadge kind={outcomeKind(item.outcome)}>{item.outcome}</StatusBadge>.</p>
                </div>
                <dl className="grid gap-x-6 gap-y-1.5 text-sm sm:grid-cols-[9rem_1fr]">
                  <dt className="text-muted-foreground">Provenance</dt>
                  <dd>{item.provenance}. {item.provenance === 'illustrative' ? 'Illustrative timestamp, not a laboratory run.' : null}</dd>
                  <dt className="text-muted-foreground">Compiled equivalence</dt>
                  <dd>{item.artifactSha256 ? <>recorded for artifact <Hash value={item.artifactSha256} /></> : 'not tested'}</dd>
                  <dt className="text-muted-foreground">Reference</dt>
                  <dd>{item.reference.name} {item.reference.version}</dd>
                  <dt className="text-muted-foreground">Target · suite</dt>
                  <dd><Mono>{item.target}</Mono> · <Mono>{item.suite.id} {item.suite.version}</Mono></dd>
                  <dt className="text-muted-foreground">Policy</dt>
                  <dd><Mono>{item.comparisonPolicyRef}</Mono></dd>
                  <dt className="text-muted-foreground">Fixture</dt>
                  <dd><Hash value={item.fixtureSha256} /></dd>
                  <dt className="text-muted-foreground">Config</dt>
                  <dd><Hash value={item.configSha256} /></dd>
                  <dt className="text-muted-foreground">Expected</dt>
                  <dd><Hash value={item.expectedSha256} /></dd>
                </dl>
                <EvidenceNote asset={item.details} />
              </article>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

function BenchmarksPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const records = state.catalog.documents.benchmarks.filter((item) => tool.benchmarkIds.includes(item.id));
  if (records.length === 0) return <EmptyPanel>Not measured. This version has no benchmark records.</EmptyPanel>;
  const measured = records.filter(hasMetrics);
  const others = records.filter((item) => !hasMetrics(item));
  const fields = [
    'workload',
    'result',
    'peakMemory',
    'artifactSize',
    'inputSize',
    'machine',
    'threads',
    'buildSettings',
    'method',
    'repetitions',
    'variability',
  ] as const;
  return (
    <div className="space-y-6">
      {measured.length > 0 ? <BenchmarkTable records={measured} /> : null}
      {others.map((item) => (
        <article key={item.id} className="space-y-3">
          <div className="flex items-center gap-2">
            <SectionHeading>
              {item.status === 'measured'
                ? 'Measured benchmark'
                : item.status === 'illustrative'
                  ? 'Illustrative data'
                  : 'Not measured'}
            </SectionHeading>
            <Badge variant={item.status === 'measured' ? 'success' : 'muted'}>{item.status}</Badge>
          </div>
          {item.note ? <p className="text-sm text-muted-foreground">{item.note}</p> : null}
          <div className="rounded-lg border">
            <Table>
              <caption className="sr-only">Benchmark fields</caption>
              <TableBody>
                {fields
                  .filter((key) => item[key] !== undefined)
                  .map((key) => (
                    <TableRow key={key}>
                      <TableHead scope="row" className="w-36 font-mono">{key}</TableHead>
                      <TableCell className="whitespace-normal">{item[key]}</TableCell>
                    </TableRow>
                  ))}
              </TableBody>
            </Table>
          </div>
        </article>
      ))}
    </div>
  );
}

function DownloadsPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const artifacts = state.catalog.snapshot.artifacts.filter((item) => tool.artifactIds.includes(item.id));
  if (artifacts.length === 0) return <EmptyPanel>No artifacts are published for this version.</EmptyPanel>;
  const realTool = isRealMoonwaterTool(tool.ref.id);
  return (
    <div className="space-y-6">
      <div className="space-y-4">
        {artifacts.map((artifact) => {
          const manifest = state.catalog.documents.manifests.find((item) => item.id === artifact.buildManifestRef);
          const filename = artifact.asset.path.split('/').pop();
          return (
            <article key={artifact.id} className="space-y-3 rounded-lg border p-4">
              <div className="flex flex-wrap items-start justify-between gap-3">
                <div>
                  <h2 className="font-mono text-sm font-medium">{filename}</h2>
                  <p className="mt-1 text-xs text-muted-foreground">{artifact.asset.bytes} bytes</p>
                </div>
                {artifact.asset.redistribution === 'allowed' ? (
                  <Button asChild variant="outline" size="sm">
                    <a href={catalogAssetUrl(artifact.asset.path)} download><Download /> Download {filename}</a>
                  </Button>
                ) : null}
              </div>
              <dl className="grid gap-x-6 gap-y-1.5 text-sm sm:grid-cols-[9rem_1fr]">
                <dt className="text-muted-foreground">Target</dt>
                <dd><Mono>{artifact.target}</Mono></dd>
                <dt className="text-muted-foreground">Interface</dt>
                <dd><Mono>{artifact.interface}</Mono></dd>
                <dt className="text-muted-foreground">SHA-256</dt>
                <dd><Hash value={artifact.asset.sha256} /></dd>
                <dt className="text-muted-foreground">Build</dt>
                <dd>{manifest?.summary}</dd>
                <dt className="text-muted-foreground">Browser adapter</dt>
                <dd>{artifact.demoAdapterId ? <Mono>{artifact.demoAdapterId}</Mono> : `No browser adapter supports target ${artifact.target}.`}</dd>
              </dl>
              {artifact.asset.redistribution !== 'allowed' ? (
                <p className="text-sm text-muted-foreground">Public distribution is disabled until redistribution is reviewed. No download is offered.</p>
              ) : null}
            </article>
          );
        })}
      </div>

      {realTool ? (
        <section
          data-testid="tool-distribution-channels"
          className="space-y-4 rounded-lg border bg-muted/20 p-4"
        >
          <div className="space-y-1">
            <h2 className="text-sm font-medium text-foreground">Native CLI, SDKs &amp; Source Packages</h2>
            <p className="text-xs text-muted-foreground">
              Every shipped Moonwater tool runs from the same audited Rust core across native binaries, WebAssembly, Python, and copy-pasteable source.
            </p>
          </div>
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="space-y-2 rounded-md border bg-background p-3 text-sm">
              <div className="flex items-center justify-between gap-2">
                <p className="font-medium text-foreground">Prebuilt Native CLI &amp; Offline Bundles</p>
                <a
                  href={GITHUB_LATEST_RELEASE_URL}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                >
                  GitHub Releases <ExternalLink className="size-3" />
                </a>
              </div>
              <p className="text-xs text-muted-foreground">
                Linux <Mono>x86_64</Mono> and macOS <Mono>arm64</Mono> tarballs, air-gapped LMIC offline bundles, Homebrew formula (<Mono>moonwater.rb</Mono>), and <Mono>SHA256SUMS.txt</Mono>.
              </p>
            </div>

            <div className="space-y-2 rounded-md border bg-background p-3 text-sm">
              <div className="flex items-center justify-between gap-2">
                <p className="font-medium text-foreground">JS / TS WebAssembly SDK</p>
                <a
                  href={NPM_WASM_URL}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                >
                  npm (@moonwater/wasm) <ExternalLink className="size-3" />
                </a>
              </div>
              <p className="font-mono text-xs text-muted-foreground">npm install @moonwater/wasm</p>
            </div>

            <div className="space-y-2 rounded-md border bg-background p-3 text-sm">
              <div className="flex items-center justify-between gap-2">
                <p className="font-medium text-foreground">Typed Python SDK (0 runtime deps)</p>
                <a
                  href={PYPI_MOONWATER_URL}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                >
                  PyPI (moonwater) <ExternalLink className="size-3" />
                </a>
              </div>
              <p className="font-mono text-xs text-muted-foreground">pip install moonwater</p>
            </div>

            <div className="space-y-2 rounded-md border bg-background p-3 text-sm">
              <div className="flex items-center justify-between gap-2">
                <p className="font-medium text-foreground">Public Cargo Workspace &amp; Vendoring</p>
                <a
                  href={GITHUB_REPO_URL}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                >
                  GitHub Repo <ExternalLink className="size-3" />
                </a>
              </div>
              <p className="font-mono text-xs text-muted-foreground">moonwater vendor {tool.ref.id} --out ./vendor</p>
            </div>

            <div className="space-y-2 rounded-md border bg-background p-3 text-sm sm:col-span-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <p className="font-medium text-foreground">Signed OCI Containers &amp; Workflow Modules (Nextflow · Snakemake · WDL)</p>
                <div className="flex flex-wrap items-center gap-3">
                  <a
                    href={GHCR_CONTAINER_URL}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                  >
                    GHCR Images <ExternalLink className="size-3" />
                  </a>
                  <a
                    href={WORKFLOW_MODULES_URL}
                    target="_blank"
                    rel="noreferrer"
                    className="inline-flex items-center gap-1 text-xs font-medium text-foreground underline underline-offset-4"
                  >
                    Starter Modules <ExternalLink className="size-3" />
                  </a>
                </div>
              </div>
              <p className="text-xs text-muted-foreground">
                Multi-arch (<Mono>amd64</Mono>/<Mono>arm64</Mono>) <Mono>FROM scratch</Mono> static binary (<Mono>ghcr.io/gmanthony/moonwater:1.7.0</Mono>) and Nextflow/Snakemake/WDL image (<Mono>ghcr.io/gmanthony/moonwater:1.7.0-workflow</Mono>) with SLSA build-provenance attestations.
              </p>
            </div>
          </div>
        </section>
      ) : null}
    </div>
  );
}

function PortTable({ title, ports }: { title: string; ports: ToolVersion['inputs'] }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  return (
    <Section title={title}>
      {ports.length === 0 ? <p className="text-sm text-muted-foreground">None.</p> : (
        <div className="rounded-lg border">
          <Table>
            <caption className="sr-only">{title}</caption>
            <TableHeader><TableRow className="hover:bg-transparent"><TableHead>Port</TableHead><TableHead>Type</TableHead><TableHead>Semantic contract</TableHead></TableRow></TableHeader>
            <TableBody>
              {ports.map((port) => {
                const semantic = state.catalog.documents.semanticContracts.find((item) => item.id === port.semanticContractRef);
                return (
                  <TableRow key={port.name}>
                    <TableCell className="font-mono text-[0.8125rem]">{port.name}{port.required ? '' : ' (optional)'}</TableCell>
                    <TableCell className="whitespace-nowrap font-mono text-[0.8125rem]">{port.type.id} {port.type.version}</TableCell>
                    <TableCell className="text-muted-foreground">{semantic?.summary}</TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      )}
    </Section>
  );
}

function EvidenceNote({ asset }: { asset: Asset }) {
  const text = useAssetText(asset);
  let note = text;
  try {
    const parsed = JSON.parse(text) as { note?: unknown };
    if (typeof parsed.note === 'string') note = parsed.note;
  } catch {
    note = text;
  }
  return <p className="text-sm text-muted-foreground">{note}</p>;
}

function useAssetText(asset: Asset | undefined, maxChars = 8000): string {
  const path = asset?.path ?? '';
  const sha = asset?.sha256 ?? '';
  const allowed = asset?.redistribution === 'allowed';
  const [loaded, setLoaded] = useState<{ key: string; text: string } | null>(null);
  useEffect(() => {
    if (!asset || !allowed) return;
    let cancelled = false;
    const key = `${path}:${sha}:${maxChars}`;
    fetchCatalogAsset(asset)
      .then((bytes) => {
        if (cancelled) return;
        const raw = new TextDecoder().decode(bytes);
        setLoaded({ key, text: raw.length > maxChars ? `${raw.slice(0, maxChars)}\n… Preview truncated.` : raw });
      })
      .catch((error: unknown) => {
        if (!cancelled) setLoaded({ key, text: error instanceof Error ? error.message : 'Preview failed to load.' });
      });
    return () => {
      cancelled = true;
    };
  }, [asset, path, sha, allowed, maxChars]);
  if (!asset) return '';
  if (!allowed) return 'Public distribution is disabled until redistribution is reviewed.';
  const key = `${path}:${sha}:${maxChars}`;
  if (!loaded || loaded.key !== key) return 'Loading fixture.';
  return loaded.text;
}

function readTab(value: string | null): Tab {
  return TABS.includes(value as Tab) ? value as Tab : 'overview';
}

function versionHref(tool: ToolVersion, search: URLSearchParams): string {
  const next = new URLSearchParams(search);
  return `/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`;
}

