import { useMemo, useRef, useState } from 'react';
import { Link } from 'react-router';
import {
  AlertTriangle,
  CheckCircle2,
  FolderOpen,
  RotateCcw,
  ShieldCheck,
  Trash2,
  Wand2,
} from 'lucide-react';
import { configErrors } from '../catalog/config.ts';
import { findTool } from '../catalog/model.ts';
import type { Catalog, SchemaField } from '../catalog/types.ts';
import { Field, Mono } from '../components/design.tsx';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Checkbox } from '../components/ui/checkbox.tsx';
import { Input } from '../components/ui/input.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { Separator } from '../components/ui/separator.tsx';
import { formatByteCount } from '../workbench/recipeRunner.ts';
import type { ByoWasmModule } from './byoWasm.ts';
import { FORMAT_DESCRIPTORS, inferFormatsForPort, portFormatBadge } from './formats.ts';
import { resolveStepTool } from './model.ts';
import type {
  ComposerGraph,
  ComposerMetadata,
  ComposerSelection,
  ComposerValidationResult,
  CustomWasmArtifactDescriptor,
  FormatId,
} from './types.ts';

export function NodeInspector({
  catalog,
  graph,
  validation,
  selection,
  byoModules,
  onUpdateMeta,
  onRenameInput,
  onUpdateInput,
  onRemoveInput,
  onRenameStep,
  onUpdateStepConfig,
  onUpdateCustomArtifact,
  onReplaceByoWasm,
  onRemoveStep,
  onRemoveEdge,
}: {
  catalog: Catalog;
  graph: ComposerGraph;
  validation: ComposerValidationResult;
  selection: ComposerSelection;
  byoModules?: ReadonlyMap<string, ByoWasmModule>;
  onUpdateMeta: (patch: Partial<ComposerMetadata>) => void;
  onRenameInput: (oldId: string, newId: string) => void;
  onUpdateInput: (inputId: string, patch: { description?: string; formats?: FormatId[] }) => void;
  onRemoveInput: (inputId: string) => void;
  onRenameStep: (oldId: string, newId: string) => void;
  onUpdateStepConfig: (stepId: string, config: Record<string, unknown>, configText?: string) => void;
  onUpdateCustomArtifact?: (
    stepId: string,
    updater: (prev: CustomWasmArtifactDescriptor) => CustomWasmArtifactDescriptor,
  ) => void;
  onReplaceByoWasm?: (
    stepId: string,
    file: File,
    options: { requireSha256Match: boolean },
  ) => Promise<string | null>;
  onRemoveStep: (stepId: string) => void;
  onRemoveEdge: (edgeId: string) => void;
}) {
  const [showRawJson, setShowRawJson] = useState(false);
  const [byoReplaceError, setByoReplaceError] = useState<{ stepId: string; message: string } | null>(null);
  const [byoPortsDraft, setByoPortsDraft] = useState<{ stepId: string; text: string } | null>(null);
  const byoFileRef = useRef<HTMLInputElement | null>(null);
  const byoSwapFileRef = useRef<HTMLInputElement | null>(null);

  const selectedInput = selection?.kind === 'input'
    ? graph.inputs.find((n) => n.id === selection.id)
    : undefined;
  const selectedStep = selection?.kind === 'step'
    ? graph.steps.find((s) => s.id === selection.id)
    : undefined;
  const selectedEdge = selection?.kind === 'edge'
    ? graph.edges.find((e) => e.id === selection.id)
    : undefined;

  const selectedTool = useMemo(
    () =>
      selectedStep && !selectedStep.customArtifact
        ? findTool(catalog, selectedStep.toolRef.id, selectedStep.toolRef.version)
        : undefined,
    [catalog, selectedStep],
  );
  const selectedSchema = useMemo(
    () => (selectedTool ? catalog.documents.configSchemas.find((s) => s.id === selectedTool.configSchemaRef) : undefined),
    [catalog, selectedTool],
  );

  // 1. Selected Input Port Node Inspector
  if (selectedInput) {
    const connectedEdge = graph.edges.find(
      (e): e is Extract<typeof e, { kind: 'input' }> =>
        e.kind === 'input' && e.fromInputId === selectedInput.id,
    );
    const targetStep = connectedEdge
      ? graph.steps.find((s) => s.id === connectedEdge.toStepId)
      : undefined;
    const targetTool = targetStep ? resolveStepTool(catalog, targetStep) : undefined;
    const targetPort = connectedEdge
      ? targetTool?.inputs.find((p) => p.name === connectedEdge.toPort)
      : undefined;

    const toggleFormat = (fmt: FormatId, checked: boolean) => {
      const next = checked
        ? [...new Set([...selectedInput.formats, fmt])]
        : selectedInput.formats.filter((item) => item !== fmt);
      onUpdateInput(selectedInput.id, { formats: next });
    };

    return (
      <Card data-testid="inspector-input-node" className="gap-4 py-5">
        <CardHeader className="px-5">
          <div className="flex items-center justify-between gap-2">
            <CardTitle className="text-sm">Input Port Inspector</CardTitle>
            <Badge variant="outline">external input</Badge>
          </div>
          <CardDescription className="font-mono text-xs">{selectedInput.id}</CardDescription>
        </CardHeader>
        <CardContent className="space-y-4 px-5">
          <Field label="Port ID" htmlFor="inspector-input-id">
            <Input
              id="inspector-input-id"
              aria-label="Input port ID"
              className="font-mono text-xs"
              value={selectedInput.id}
              onChange={(event) => onRenameInput(selectedInput.id, event.target.value)}
            />
          </Field>

          <Field label="Description" htmlFor="inspector-input-desc">
            <Input
              id="inspector-input-desc"
              aria-label="Input port description"
              className="text-xs"
              value={selectedInput.description}
              onChange={(event) => onUpdateInput(selectedInput.id, { description: event.target.value })}
            />
          </Field>

          <div className="space-y-2">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-muted-foreground">Declared input format(s)</span>
              {targetPort ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-xs"
                  onClick={() =>
                    onUpdateInput(selectedInput.id, {
                      formats: inferFormatsForPort(targetPort, targetStep?.config),
                    })
                  }
                >
                  <Wand2 className="size-3" /> Match target
                </Button>
              ) : null}
            </div>
            <div className="grid grid-cols-1 gap-1.5 rounded-lg border bg-muted/20 p-2.5 sm:grid-cols-2">
              {FORMAT_DESCRIPTORS.map((descriptor) => {
                const checked = selectedInput.formats.includes(descriptor.id);
                const checkboxId = `input-fmt-${descriptor.id}`;
                return (
                  <label
                    key={descriptor.id}
                    htmlFor={checkboxId}
                    className="flex cursor-pointer items-center gap-2 text-xs"
                  >
                    <Checkbox
                      id={checkboxId}
                      checked={checked}
                      onCheckedChange={(val) => toggleFormat(descriptor.id, val === true)}
                    />
                    <span>{descriptor.shortLabel}</span>
                  </label>
                );
              })}
            </div>
          </div>

          <Separator />

          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-full text-destructive hover:text-destructive"
            onClick={() => onRemoveInput(selectedInput.id)}
          >
            <Trash2 className="size-3.5" /> Remove input port
          </Button>
        </CardContent>
      </Card>
    );
  }

  // 2A. Selected Custom BYO-WASM Step Node Inspector
  if (selectedStep && selectedStep.customArtifact) {
    const custom = selectedStep.customArtifact;
    const loadedModule = byoModules?.get(custom.sha256);
    const isStreamingLocked = custom.abi === 'moonwater-stream-v1';
    const stepIssues = validation.issues.filter((i) => i.nodeId === selectedStep.id);
    const rawDraft = selectedStep.configText ?? JSON.stringify(selectedStep.config, null, 2);
    const activePortsText =
      byoPortsDraft?.stepId === selectedStep.id
        ? byoPortsDraft.text
        : custom.inputPorts.join(', ');
    const activeError =
      byoReplaceError?.stepId === selectedStep.id ? byoReplaceError.message : null;

    const handleCustomRawJsonChange = (text: string) => {
      try {
        const parsed: unknown = JSON.parse(text);
        if (typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)) {
          onUpdateStepConfig(selectedStep.id, parsed as Record<string, unknown>, text);
          return;
        }
      } catch {
        // Keep invalid text draft so validator surfaces exact JSON syntax error.
      }
      onUpdateStepConfig(selectedStep.id, selectedStep.config, text);
    };

    const handleCustomFilePick = async (
      file: File | undefined,
      requireSha256Match: boolean,
    ) => {
      if (!file || !onReplaceByoWasm) return;
      const err = await onReplaceByoWasm(selectedStep.id, file, { requireSha256Match });
      if (err) {
        setByoReplaceError({ stepId: selectedStep.id, message: err });
      } else {
        setByoReplaceError(null);
        setByoPortsDraft(null);
      }
    };

    return (
      <Card data-testid="inspector-custom-step-node" className="gap-4 py-5">
        <CardHeader className="px-5">
          <div className="flex items-start justify-between gap-2">
            <div className="min-w-0">
              <CardTitle className="truncate text-sm">{selectedStep.toolRef.id}</CardTitle>
              <CardDescription className="mt-0.5 font-mono text-xs">
                {selectedStep.toolRef.id}@{selectedStep.toolRef.version}
              </CardDescription>
            </div>
            <Badge variant="warning">BYO-WASM</Badge>
          </div>
        </CardHeader>

        <CardContent className="space-y-4 px-5">
          <Alert variant="warning">
            <AlertTriangle />
            <AlertDescription className="text-xs">
              <strong className="font-medium text-foreground">
                User-supplied WASM · unverified by Moonwater catalog.
              </strong>{' '}
              Executes locally in your browser with zero host imports. Sealed catalog ADR-0008 CLI receipts are disabled for runs containing unverified modules.
            </AlertDescription>
          </Alert>

          <div className="space-y-2 rounded-lg border bg-muted/20 p-2.5 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-1.5">
              {loadedModule ? (
                <Badge variant="success" className="text-[10px]">
                  <ShieldCheck className="size-3" /> 0 host imports verified
                </Badge>
              ) : (
                <Badge variant="destructive" className="text-[10px]">
                  .wasm binary required
                </Badge>
              )}
              <Badge variant="outline" className="text-[10px]">
                {custom.abi}
              </Badge>
            </div>

            {loadedModule ? (
              <p className="text-[11px] text-muted-foreground">
                Loaded local module: <Mono className="text-foreground">{loadedModule.filename}</Mono> ({formatByteCount(loadedModule.byteLength)})
              </p>
            ) : (
              <p className="text-[11px] text-destructive">
                Imported custom step requires selecting the matching local <Mono>.wasm</Mono> file (SHA-256 verified fail-closed) before execution.
              </p>
            )}

            <div className="space-y-0.5">
              <span className="text-[11px] font-medium text-muted-foreground">SHA-256</span>
              <p className="break-all font-mono text-[10px] leading-relaxed text-foreground">
                {custom.sha256}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-1.5 pt-1">
              <input
                ref={byoFileRef}
                type="file"
                accept=".wasm,application/wasm"
                aria-label={`Select WASM module for ${selectedStep.id}`}
                className="hidden"
                onChange={(event) => {
                  void handleCustomFilePick(event.target.files?.[0], !loadedModule);
                  event.target.value = '';
                }}
              />
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-7 text-xs"
                onClick={() => byoFileRef.current?.click()}
              >
                <FolderOpen className="size-3.5" />{' '}
                {loadedModule ? 'Replace .wasm module' : 'Select matching .wasm module'}
              </Button>
              {!loadedModule ? (
                <>
                  <input
                    ref={byoSwapFileRef}
                    type="file"
                    accept=".wasm,application/wasm"
                    aria-label={`Replace WASM module for ${selectedStep.id}`}
                    className="hidden"
                    onChange={(event) => {
                      void handleCustomFilePick(event.target.files?.[0], false);
                      event.target.value = '';
                    }}
                  />
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs text-muted-foreground"
                    onClick={() => byoSwapFileRef.current?.click()}
                  >
                    Replace .wasm module
                  </Button>
                </>
              ) : null}
            </div>

            {activeError ? (
              <Alert variant="destructive" className="mt-1">
                <AlertTriangle />
                <AlertDescription className="text-xs">{activeError}</AlertDescription>
              </Alert>
            ) : null}
          </div>

          <Field label="Step ID" htmlFor="inspector-step-id">
            <Input
              id="inspector-step-id"
              aria-label="Step ID"
              className="font-mono text-xs"
              value={selectedStep.id}
              onChange={(event) => onRenameStep(selectedStep.id, event.target.value)}
            />
          </Field>

          {/* Input Ports */}
          {isStreamingLocked ? (
            <div className="space-y-1.5 rounded-lg border bg-muted/20 p-2.5 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="font-medium text-foreground">Input ports</span>
                <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                  mw_stream_port_order
                </Badge>
              </div>
              <div className="flex flex-wrap gap-1">
                {custom.inputPorts.map((portName) => (
                  <Badge key={portName} variant="secondary" className="font-mono text-[10px]">
                    in:{portName}
                  </Badge>
                ))}
              </div>
              <p className="text-[11px] text-muted-foreground">
                Locked to the exact port order exported by <Mono>mw_stream_port_order()</Mono>.
              </p>
            </div>
          ) : (
            <Field
              label="Input port(s)"
              htmlFor="inspector-byo-input-ports"
              hint={
                custom.abi === 'moonwater-abi-v2'
                  ? 'Comma-separated ABI v2 named input ports (e.g. a, b).'
                  : 'Single ABI v1 input port name (e.g. input).'
              }
            >
              <Input
                id="inspector-byo-input-ports"
                aria-label="Custom WASM input ports"
                className="font-mono text-xs"
                value={activePortsText}
                onChange={(event) => {
                  const text = event.target.value;
                  setByoPortsDraft({ stepId: selectedStep.id, text });
                  const parsed = text
                    .split(',')
                    .map((item) => item.trim())
                    .filter((item) => item.length > 0);
                  onUpdateCustomArtifact?.(selectedStep.id, (prev) => ({
                    ...prev,
                    inputPorts: parsed,
                  }));
                }}
              />
            </Field>
          )}

          <div className="grid grid-cols-2 gap-2.5">
            <Field label="Output port" htmlFor="inspector-byo-output-port">
              <Input
                id="inspector-byo-output-port"
                aria-label="Custom WASM output port"
                className="font-mono text-xs"
                value={custom.outputPort}
                onChange={(event) => {
                  const nextName = event.target.value;
                  onUpdateCustomArtifact?.(selectedStep.id, (prev) => ({
                    ...prev,
                    outputPort: nextName,
                  }));
                }}
              />
            </Field>

            <Field label="Output kind" htmlFor="inspector-byo-output-kind">
              <NativeSelect
                id="inspector-byo-output-kind"
                aria-label="Custom WASM output kind"
                className="h-9 bg-background font-mono text-xs"
                value={custom.outputKind}
                onChange={(event) => {
                  const nextKind = event.target.value === 'json' ? 'json' : 'bytes';
                  onUpdateCustomArtifact?.(selectedStep.id, (prev) => ({
                    ...prev,
                    outputKind: nextKind,
                  }));
                }}
              >
                <option value="bytes">bytes</option>
                <option value="json">json</option>
              </NativeSelect>
            </Field>
          </div>

          <div className="space-y-2">
            <span className="text-xs font-medium text-muted-foreground">
              Configuration (raw JSON)
            </span>
            <textarea
              aria-label={`Step ${selectedStep.id} config JSON`}
              rows={5}
              spellCheck={false}
              value={rawDraft}
              onChange={(event) => handleCustomRawJsonChange(event.target.value)}
              className="w-full rounded-md border border-input bg-background p-2.5 font-mono text-xs leading-relaxed text-foreground shadow-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
            />
          </div>

          {stepIssues.length > 0 ? (
            <div className="space-y-1.5">
              {stepIssues.map((issue, idx) => (
                <Alert
                  key={`${issue.code}-${idx}`}
                  variant={issue.severity === 'error' ? 'destructive' : 'warning'}
                >
                  <AlertTriangle />
                  <AlertDescription className="text-xs">{issue.message}</AlertDescription>
                </Alert>
              ))}
            </div>
          ) : null}

          <Separator />

          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-full text-destructive hover:text-destructive"
            onClick={() => onRemoveStep(selectedStep.id)}
          >
            <Trash2 className="size-3.5" /> Remove step
          </Button>
        </CardContent>
      </Card>
    );
  }

  // 2B. Selected Catalog Tool Step Node Inspector
  if (selectedStep) {
    const stepIssues = validation.issues.filter((i) => i.nodeId === selectedStep.id);
    const liveConfigErrors = selectedSchema ? configErrors(selectedSchema, selectedStep.config) : [];
    const rawDraft = selectedStep.configText ?? JSON.stringify(selectedStep.config, null, 2);

    const handleFieldChange = (field: SchemaField, value: unknown) => {
      const nextConfig = { ...selectedStep.config, [field.name]: value };
      onUpdateStepConfig(selectedStep.id, nextConfig, undefined);
    };

    const handleRawJsonChange = (text: string) => {
      try {
        const parsed: unknown = JSON.parse(text);
        if (typeof parsed === 'object' && parsed !== null && !Array.isArray(parsed)) {
          onUpdateStepConfig(selectedStep.id, parsed as Record<string, unknown>, text);
          return;
        }
      } catch {
        // Keep invalid text draft so validator surfaces exact JSON syntax error.
      }
      onUpdateStepConfig(selectedStep.id, selectedStep.config, text);
    };

    return (
      <Card data-testid="inspector-step-node" className="gap-4 py-5">
        <CardHeader className="px-5">
          <div className="flex items-start justify-between gap-2">
            <div>
              <CardTitle className="text-sm">{selectedTool?.name ?? selectedStep.toolRef.id}</CardTitle>
              <CardDescription className="mt-0.5 font-mono text-xs">
                {selectedStep.toolRef.id}@{selectedStep.toolRef.version}
              </CardDescription>
            </div>
            {selectedTool ? (
              <Badge variant="outline">
                {selectedTool.inputs.length > 1 ? 'abi-v2' : 'abi-v1'}
              </Badge>
            ) : null}
          </div>
          {selectedTool ? (
            <p className="pt-1 text-xs text-muted-foreground">
              {selectedTool.summary}{' '}
              <Link
                className="font-medium text-foreground underline underline-offset-4"
                to={`/tools/${selectedTool.ref.id}/versions/${selectedTool.ref.version}`}
              >
                Inspect contract
              </Link>
            </p>
          ) : null}
        </CardHeader>

        <CardContent className="space-y-4 px-5">
          <Field label="Step ID" htmlFor="inspector-step-id">
            <Input
              id="inspector-step-id"
              aria-label="Step ID"
              className="font-mono text-xs"
              value={selectedStep.id}
              onChange={(event) => onRenameStep(selectedStep.id, event.target.value)}
            />
          </Field>

          {selectedTool ? (
            <div className="space-y-1.5 rounded-lg border bg-muted/20 p-2.5 text-xs">
              <p className="font-medium text-foreground">Ports</p>
              <div className="space-y-1 font-mono text-[11px]">
                {selectedTool.inputs.map((port) => (
                  <div key={`in-${port.name}`} className="flex items-center justify-between gap-2">
                    <span className="text-muted-foreground">in:{port.name}</span>
                    <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                      {portFormatBadge(port, selectedStep.config)}
                    </Badge>
                  </div>
                ))}
                {selectedTool.outputs.map((port) => (
                  <div key={`out-${port.name}`} className="flex items-center justify-between gap-2">
                    <span className="text-muted-foreground">out:{port.name}</span>
                    <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                      {portFormatBadge(port, selectedStep.config)}
                    </Badge>
                  </div>
                ))}
              </div>
            </div>
          ) : null}

          {/* Typed Config Editor + Raw JSON toggle */}
          <div className="space-y-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-muted-foreground">Scientific configuration</span>
              <div className="flex items-center gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-6 px-2 text-xs"
                  onClick={() => setShowRawJson((open) => !open)}
                >
                  {showRawJson ? 'Typed fields' : 'Raw JSON'}
                </Button>
                {selectedTool ? (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="h-6 px-2 text-xs"
                    onClick={() =>
                      onUpdateStepConfig(selectedStep.id, { ...selectedTool.resolvedDefaults }, undefined)
                    }
                  >
                    <RotateCcw className="size-3" /> Defaults
                  </Button>
                ) : null}
              </div>
            </div>

            {showRawJson || !selectedSchema || selectedSchema.fields.length === 0 ? (
              <div className="space-y-1.5">
                {selectedSchema && selectedSchema.fields.length === 0 && !showRawJson ? (
                  <p className="text-xs text-muted-foreground">
                    This tool takes no scientific configuration parameters (<Mono>{'{}'}</Mono>).
                  </p>
                ) : (
                  <textarea
                    aria-label={`Step ${selectedStep.id} config JSON`}
                    rows={6}
                    spellCheck={false}
                    value={rawDraft}
                    onChange={(event) => handleRawJsonChange(event.target.value)}
                    className="w-full rounded-md border border-input bg-background p-2.5 font-mono text-xs leading-relaxed text-foreground shadow-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
                  />
                )}
              </div>
            ) : (
              <div className="space-y-3 rounded-lg border bg-muted/15 p-3">
                {selectedSchema.fields.map((field) => (
                  <SchemaFieldControl
                    key={field.name}
                    stepId={selectedStep.id}
                    field={field}
                    value={selectedStep.config[field.name]}
                    onChange={(val) => handleFieldChange(field, val)}
                  />
                ))}
              </div>
            )}

            {liveConfigErrors.length > 0 ? (
              <Alert variant="destructive">
                <AlertTriangle />
                <AlertDescription className="text-xs">{liveConfigErrors[0]}</AlertDescription>
              </Alert>
            ) : null}
          </div>

          {stepIssues.length > 0 ? (
            <div className="space-y-1.5">
              {stepIssues.map((issue, idx) => (
                <Alert
                  key={`${issue.code}-${idx}`}
                  variant={issue.severity === 'error' ? 'destructive' : 'warning'}
                >
                  <AlertTriangle />
                  <AlertDescription className="text-xs">{issue.message}</AlertDescription>
                </Alert>
              ))}
            </div>
          ) : null}

          <Separator />

          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-full text-destructive hover:text-destructive"
            onClick={() => onRemoveStep(selectedStep.id)}
          >
            <Trash2 className="size-3.5" /> Remove step
          </Button>
        </CardContent>
      </Card>
    );
  }

  // 3. Selected Edge Inspector
  if (selectedEdge) {
    const status = validation.edgeStatusById[selectedEdge.id];
    const compatible = status ? status.compatible : true;
    const edgeLabel =
      selectedEdge.kind === 'input'
        ? `input:${selectedEdge.fromInputId} → ${selectedEdge.toStepId}.${selectedEdge.toPort}`
        : `${selectedEdge.fromStepId}.${selectedEdge.fromPort} → ${selectedEdge.toStepId}.${selectedEdge.toPort}`;

    return (
      <Card data-testid="inspector-edge" className="gap-4 py-5">
        <CardHeader className="px-5">
          <div className="flex items-center justify-between gap-2">
            <CardTitle className="text-sm">Edge Inspector</CardTitle>
            <Badge variant={compatible ? 'success' : 'destructive'}>
              {compatible ? 'compatible' : 'incompatible'}
            </Badge>
          </div>
          <CardDescription className="font-mono text-xs">{edgeLabel}</CardDescription>
        </CardHeader>
        <CardContent className="space-y-4 px-5">
          <Alert variant={compatible ? 'muted' : 'destructive'}>
            {compatible ? <CheckCircle2 /> : <AlertTriangle />}
            <AlertDescription className="text-xs">
              {status?.reason ?? 'Edge connected.'}
            </AlertDescription>
          </Alert>
          {status?.note ? (
            <p className="text-xs text-muted-foreground">{status.note}</p>
          ) : null}
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="w-full text-destructive hover:text-destructive"
            onClick={() => onRemoveEdge(selectedEdge.id)}
          >
            <Trash2 className="size-3.5" /> Remove edge
          </Button>
        </CardContent>
      </Card>
    );
  }

  // 4. Default: Recipe Metadata Inspector
  return (
    <Card data-testid="inspector-recipe-meta" className="gap-4 py-5">
      <CardHeader className="px-5">
        <CardTitle className="text-sm">Recipe Metadata</CardTitle>
        <CardDescription className="text-xs">
          Click any node or edge on the canvas to inspect its ports and configuration.
        </CardDescription>
      </CardHeader>
      <CardContent className="space-y-3.5 px-5">
        <Field label="Recipe ID" htmlFor="meta-recipe-id">
          <Input
            id="meta-recipe-id"
            className="font-mono text-xs"
            value={graph.meta.id}
            onChange={(event) => onUpdateMeta({ id: event.target.value })}
          />
        </Field>
        <Field label="Version" htmlFor="meta-recipe-version">
          <Input
            id="meta-recipe-version"
            className="font-mono text-xs"
            value={graph.meta.version}
            onChange={(event) => onUpdateMeta({ version: event.target.value })}
          />
        </Field>
        <Field label="Name" htmlFor="meta-recipe-name">
          <Input
            id="meta-recipe-name"
            className="text-xs"
            value={graph.meta.name}
            onChange={(event) => onUpdateMeta({ name: event.target.value })}
          />
        </Field>
        <Field label="Summary" htmlFor="meta-recipe-summary">
          <textarea
            id="meta-recipe-summary"
            rows={4}
            value={graph.meta.summary}
            onChange={(event) => onUpdateMeta({ summary: event.target.value })}
            className="w-full rounded-md border border-input bg-background p-2.5 text-xs leading-relaxed text-foreground shadow-xs outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50"
          />
        </Field>
      </CardContent>
    </Card>
  );
}

function SchemaFieldControl({
  stepId,
  field,
  value,
  onChange,
}: {
  stepId: string;
  field: SchemaField;
  value: unknown;
  onChange: (value: unknown) => void;
}) {
  const inputId = `cfg-${stepId}-${field.name}`;

  if (field.kind === 'enum') {
    return (
      <Field label={field.name} htmlFor={inputId}>
        <NativeSelect
          id={inputId}
          className="h-8 bg-background font-mono text-xs"
          value={typeof value === 'string' ? value : field.default}
          onChange={(event) => onChange(event.target.value)}
        >
          {field.values.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </NativeSelect>
      </Field>
    );
  }

  if (field.kind === 'boolean') {
    const checked = typeof value === 'boolean' ? value : field.default;
    return (
      <label htmlFor={inputId} className="flex cursor-pointer items-center gap-2 text-xs">
        <Checkbox
          id={inputId}
          checked={checked}
          onCheckedChange={(val) => onChange(val === true)}
        />
        <span className="font-mono">{field.name}</span>
      </label>
    );
  }

  if (field.kind === 'integer' || field.kind === 'number') {
    const isNullable = field.kind === 'integer' && field.nullable === true;
    const numVal = typeof value === 'number'
      ? value
      : value === null
        ? null
        : typeof field.default === 'number'
          ? field.default
          : null;
    return (
      <Field
        label={field.name}
        htmlFor={inputId}
        hint={isNullable ? `Leave blank for null, or ${field.minimum} to ${field.maximum}` : `Range: ${field.minimum} to ${field.maximum}`}
      >
        <Input
          id={inputId}
          type="number"
          step={field.kind === 'integer' ? 1 : 'any'}
          min={field.minimum}
          max={field.maximum}
          placeholder={isNullable ? 'none (null)' : undefined}
          className="h-8 bg-background font-mono text-xs"
          value={numVal !== null && Number.isFinite(numVal) ? String(numVal) : ''}
          onChange={(event) => {
            const raw = event.target.value;
            if (raw === '') {
              if (isNullable) onChange(null);
              return;
            }
            const parsed = field.kind === 'integer' ? Number.parseInt(raw, 10) : Number.parseFloat(raw);
            if (!Number.isNaN(parsed)) onChange(parsed);
          }}
        />
      </Field>
    );
  }

  if (field.kind === 'string') {
    const strVal = typeof value === 'string' ? value : '';
    return (
      <Field
        label={field.name}
        htmlFor={inputId}
        hint={field.nullable ? 'Leave blank for null' : undefined}
      >
        <Input
          id={inputId}
          className="h-8 bg-background font-mono text-xs"
          value={strVal}
          onChange={(event) => {
            const next = event.target.value;
            onChange(field.nullable && next === '' ? null : next);
          }}
        />
      </Field>
    );
  }

  return (
    <div className="text-xs text-muted-foreground">
      <Mono>{field.name}</Mono>: edit via Raw JSON ({field.note})
    </div>
  );
}
