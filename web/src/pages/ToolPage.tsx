import { useEffect, useState, type ReactNode } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
import { AlertTriangle, Check, Copy, Download, FileCode2, FlaskConical, Info, Play, Square } from 'lucide-react';
import { useCatalog } from '../catalog/catalog-context.ts';
import { fetchCatalogAsset } from '../catalog/assets.ts';
import { configErrors } from '../catalog/config.ts';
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
import type { Asset, ConfigSchema, Example, ToolDoc, ToolVersion } from '../catalog/types.ts';
import { Markdown } from '../components/Markdown.tsx';
import { ParameterForm } from '../components/ParameterForm.tsx';
import { CodeBlock, ComplexityBadges, Field, Hash, Mono, PageHeader, SectionHeading, StatusBadge } from '../components/design.tsx';
import { maturityKind, outcomeKind } from '../components/status.ts';
import { downloadJson } from '../components/download.ts';
import { Alert, AlertDescription } from '../components/ui/alert.tsx';
import { Badge } from '../components/ui/badge.tsx';
import { Button } from '../components/ui/button.tsx';
import { Card, CardContent, CardHeader, CardTitle } from '../components/ui/card.tsx';
import { Empty, EmptyDescription, EmptyTitle } from '../components/ui/empty.tsx';
import { NativeSelect } from '../components/ui/native-select.tsx';
import { Separator } from '../components/ui/separator.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '../components/ui/tabs.tsx';
import { capTimeout, sitePolicy } from '../workbench/policy.ts';
import { useWorkbench } from '../workbench/useWorkbench.ts';

const TABS = ['overview', 'contract', 'source', 'examples', 'validation', 'benchmarks', 'downloads'] as const;
type Tab = (typeof TABS)[number];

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
  return <ToolVersionPage tool={tool} pinned={Boolean(pinned)} />;
}

function ToolVersionPage({ tool, pinned }: { tool: ToolVersion; pinned: boolean }) {
  const state = useCatalog();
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
  if ((selected?.id ?? '') !== configExample) {
    setConfigExample(selected?.id ?? '');
    setConfig(baseConfig);
    setFormInvalid(false);
  }
  useEffect(() => {
    dismiss();
  }, [selected?.id, dismiss]);
  if (!catalog) return null;

  const artifact = artifactFor(catalog, selected?.executableArtifactId);
  const runnable = Boolean(selected && exampleIsRunnable(selected, artifact));
  const downloadable = catalog.snapshot.artifacts.find((item) => tool.artifactIds.includes(item.id) && item.asset.redistribution === 'allowed');
  const errors = schema ? configErrors(schema, config) : ['Configuration schema is missing.'];
  const expectation = selected ? selectExpectation(examples, tool.resolvedDefaults, selected, config) : undefined;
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

  const busy = ['preparing', 'ready', 'running', 'comparing'].includes(workbench.view.phase);
  const blocked = busy || formInvalid || errors.length > 0;

  return (
    <div className="space-y-8">
      <PageHeader eyebrow={tool.ref.id} title={tool.name} description={tool.summary}>
        <div className="flex flex-wrap items-center gap-2 pt-1 text-sm text-muted-foreground">
          <Badge variant="outline">{tool.ref.version}</Badge>
          <StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge>
          <ComplexityBadges complexity={doc?.complexity} to={contractHref(search)} />
          <span>{pinned ? 'Pinned version' : 'Default version'} {tool.ref.version}</span>
          {!pinned ? (
            <span>
              · This URL tracks the default version.{' '}
              <Link className="font-medium text-foreground underline underline-offset-4" to={versionHref(tool, search)}>Open the pinned version</Link>
            </span>
          ) : null}
        </div>
      </PageHeader>
      <div className="space-y-3">
        <Alert variant="muted">
          <Info />
          <AlertDescription>
            {isFixtureRecord
              ? 'Development fixture. Not a released Moonwater tool. Not scientifically validated.'
              : 'Experimental Moonwater microtool in a development snapshot. Not a released version. Not scientifically validated.'}
          </AlertDescription>
        </Alert>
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
              {tab === 'overview' && doc ? <Overview doc={doc} tool={tool} validation={validation?.state ?? 'not-provided'} /> : null}
              {tab === 'contract' && schema ? (
                <ContractPanel tool={tool} doc={doc} schema={schema} config={config} onChange={setConfig} onInvalid={setFormInvalid} />
              ) : null}
              {tab === 'source' ? <SourcePanel tool={tool} /> : null}
              {tab === 'examples' ? (
                <ExamplesPanel
                  examples={examples}
                  selected={selected}
                  onSelect={selectExample}
                  schema={schema}
                  config={config}
                  onChange={setConfig}
                  onInvalid={setFormInvalid}
                  expectation={expectation}
                  view={workbench.view}
                  tool={tool}
                  budget={capTimeout(budget)}
                />
              ) : null}
              {tab === 'validation' ? <ValidationPanel tool={tool} /> : null}
              {tab === 'benchmarks' ? <BenchmarksPanel tool={tool} /> : null}
              {tab === 'downloads' ? <DownloadsPanel tool={tool} /> : null}
            </TabsContent>
          </Tabs>
          <Separator />
          <div>
            <Button type="button" variant="ghost" size="sm" className="-ml-3 text-muted-foreground" aria-pressed={rawOpen} onClick={() => setRawOpen((open) => !open)}>
              <FileCode2 /> {rawOpen ? 'Hide raw metadata' : 'Show raw metadata'}
            </Button>
            {rawOpen ? <CodeBlock id="raw-metadata" className="mt-2">{JSON.stringify(tool.ref, null, 2)}</CodeBlock> : null}
          </div>
        </div>
        <aside className="order-1 lg:order-2">
          <Card className="gap-4 py-5 lg:sticky lg:top-20">
            <CardHeader className="px-5">
              <CardTitle className="text-sm">This version</CardTitle>
            </CardHeader>
            <CardContent className="space-y-4 px-5">
              <div className="space-y-2 text-sm">
                <MetaRow label="Version"><Mono>{tool.ref.version}</Mono></MetaRow>
                <MetaRow label="Maturity"><StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge></MetaRow>
                <p className="text-sm">
                  <span className="text-muted-foreground">Scientific validation:</span>{' '}
                  <Mono>{validation?.state ?? 'not-provided'}</Mono>
                </p>
              </div>
              <div className="flex flex-col gap-2">
                {runnable && artifact ? (
                  <Button
                    type="button"
                    aria-disabled={blocked}
                    onClick={() => {
                      if (blocked || !selected || !expectation) return;
                      setTab('examples');
                      void workbench.run({
                        snapshotId: catalog.snapshot.snapshotId,
                        tool: tool.ref,
                        exampleId: selected.id,
                        artifact,
                        input: selected.input,
                        moduleAsset: artifact.asset,
                        config,
                        expectation,
                        policy,
                        timeoutMs: budget,
                      });
                    }}
                  >
                    <Play /> Run example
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
                    window.location.assign(`/tools/${tool.ref.id}/versions/${event.target.value}?${next.toString()}`);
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

function MetaRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <span className="text-muted-foreground">{label}</span>
      {children}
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

function Overview({ doc, tool, validation }: { doc: ToolDoc; tool: ToolVersion; validation: string }) {
  return (
    <div className="max-w-3xl space-y-8">
      <p className="text-[0.9375rem] leading-7">{doc.whenToUse}</p>
      <div className="grid gap-3 sm:grid-cols-3">
        <MetaTile label="Inputs" value={tool.inputs.map((port) => port.name).join(', ') || 'none'} />
        <MetaTile label="Outputs" value={tool.outputs.map((port) => port.name).join(', ') || 'none'} />
        <MetaTile label="Scientific validation" value={validation} />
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

function MetaTile({ label, value }: { label: string; value: string }) {
  return (
    <div className="rounded-lg border p-3">
      <p className="text-xs text-muted-foreground">{label}</p>
      <p className="mt-1 font-mono text-[0.8125rem]">{value}</p>
    </div>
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
      <Section title="Scientific parameters">
        <ParameterForm schema={schema} config={config} resetKey={refKey(tool.ref)} onChange={onChange} onInvalid={onInvalid} />
        <Button type="button" variant="outline" size="sm" onClick={() => downloadJson(`${tool.ref.id}-${tool.ref.version}-defaults.json`, tool.resolvedDefaults)}>
          <Download /> Export defaults
        </Button>
      </Section>
      <Section title="Execution settings">
        <p className="text-sm leading-6 text-muted-foreground">
          Site policy caps a browser run at {sitePolicy.executeTimeoutMs / 1000} seconds, inputs at 5 MiB, and module plus assets at 50 MiB.
          These are execution settings, not scientific parameters.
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
  return (
    <div className="space-y-6">
      <p className="max-w-3xl text-sm leading-6 text-muted-foreground">
        Inspect and copy the exact versioned Rust source directly into your project. Upstream Moonwater conformance evidence applies only to the unmodified version{' '}
        <Mono className="text-foreground">{tool.ref.version}</Mono>.
      </p>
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
  schema: ConfigSchema | undefined;
  config: Record<string, unknown>;
  onChange: (config: Record<string, unknown>) => void;
  onInvalid: (invalid: boolean) => void;
  expectation: ReturnType<typeof selectExpectation> | undefined;
  view: ReturnType<typeof useWorkbench>['view'];
  tool: ToolVersion;
  budget: number;
}) {
  const preview = useAssetText(props.selected?.input);
  const state = useCatalog();
  if (!props.selected) return <EmptyPanel>No examples are published for this version.</EmptyPanel>;
  const provenance = state.status === 'ready'
    ? state.catalog.documents.provenance.find((item) => item.id === props.selected?.fixtureProvenanceRef)
    : undefined;
  const finished = props.view.phase === 'completed' || props.view.phase === 'failed' || props.view.phase === 'timed-out';
  return (
    <div className="space-y-8">
      <div className="grid gap-4 md:grid-cols-[minmax(0,1fr)_auto] md:items-end">
        <Field label="Example" htmlFor="example-select">
          <NativeSelect id="example-select" value={props.selected.id} onChange={(event) => props.onSelect(event.target.value)}>
            {props.examples.map((example) => <option key={example.id} value={example.id}>{example.label}</option>)}
          </NativeSelect>
        </Field>
        <Button type="button" variant="outline" onClick={() => props.onChange({ ...props.tool.resolvedDefaults, ...props.selected?.config })}>
          Reset example
        </Button>
      </div>

      <Section
        title="Input"
        description={<>{props.selected.executableArtifactId ? 'Executable fixture.' : 'Recorded example. This site does not execute a tool for it.'} {provenance?.summary}</>}
      >
        <div className="overflow-hidden rounded-lg border">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-muted/40 px-4 py-2 text-xs text-muted-foreground">
            <span>Fixture size: <Mono className="text-foreground">{props.selected.input.bytes} bytes</Mono>. SHA-256 <Hash value={props.selected.input.sha256} /></span>
            {props.selected.input.redistribution === 'allowed' ? (
              <a className="inline-flex items-center gap-1 font-medium text-foreground underline-offset-4 hover:underline" href={catalogAssetUrl(props.selected.input.path)} download>
                <Download className="size-3.5" /> Download fixture
              </a>
            ) : null}
          </div>
          <pre className="max-h-72 overflow-auto p-4 font-mono text-[0.8125rem] leading-relaxed">{preview}</pre>
        </div>
        {props.selected.input.redistribution !== 'allowed' ? <p className="text-sm text-muted-foreground">Public distribution is disabled until redistribution is reviewed.</p> : null}
      </Section>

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

      <Section title="Observed output">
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
        ) : null}
      </Section>
    </div>
  );
}

function EmptyPanel({ children }: { children: ReactNode }) {
  return <div className="rounded-lg border border-dashed p-8 text-center text-sm text-muted-foreground">{children}</div>;
}

function ValidationPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const records = state.catalog.snapshot.evidence.filter((item) => tool.evidenceIds.includes(item.id));
  if (records.length === 0) {
    return <EmptyPanel>No evidence records are published for this version. Component conformance: not tested. Scientific validation: not provided.</EmptyPanel>;
  }
  return (
    <div className="space-y-4">
      <p className="max-w-3xl text-sm text-muted-foreground">Passing a listed case is not universal correctness, clinical suitability, or scientific validation of a workflow.</p>
      {records.map((item) => (
        <article key={item.id} className="space-y-4 rounded-lg border p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="flex items-center gap-2 font-mono text-sm font-medium"><FlaskConical className="size-4 text-muted-foreground" />{item.id}</h2>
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
  );
}

function BenchmarksPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const records = state.catalog.documents.benchmarks.filter((item) => tool.benchmarkIds.includes(item.id));
  if (records.length === 0) return <EmptyPanel>Not measured. This version has no benchmark records.</EmptyPanel>;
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
      {records.map((item) => (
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
  return (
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

function contractHref(search: URLSearchParams): string {
  const next = new URLSearchParams(search);
  next.set('tab', 'contract');
  return `?${next.toString()}`;
}

function versionHref(tool: ToolVersion, search: URLSearchParams): string {
  const next = new URLSearchParams(search);
  return `/tools/${tool.ref.id}/versions/${tool.ref.version}?${next.toString()}`;
}

