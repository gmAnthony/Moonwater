import { useEffect, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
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
import { downloadJson } from '../components/download.ts';
import { capTimeout, sitePolicy } from '../workbench/policy.ts';
import { useWorkbench } from '../workbench/useWorkbench.ts';

const TABS = ['overview', 'contract', 'examples', 'validation', 'benchmarks', 'downloads'] as const;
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
    return <p>This tool is not in snapshot {catalog.snapshot.snapshotId}.</p>;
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

  return (
    <div className="space-y-4">
      <p className="rounded-md border border-line bg-card px-3 py-2 text-sm">Development fixture. Not a released Moonwater tool. Not scientifically validated.</p>
      {tool.maturity === 'deprecated' ? (
        <p className="rounded-md border border-warn px-3 py-2 text-sm text-warn">Deprecated. Historical records on this version do not apply to other releases.</p>
      ) : null}
      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
        <div className="order-2 min-w-0 space-y-4 lg:order-1">
          <div>
            <h1 className="text-2xl font-semibold text-navy">{tool.name}</h1>
            <p className="mt-1 font-mono text-xs text-muted">{tool.ref.id} · {pinned ? 'Pinned version' : 'Default version'} {tool.ref.version}</p>
            {!pinned ? (
              <p className="mt-2 text-sm">
                This URL tracks the default version.{' '}
                <Link className="text-teal" to={versionHref(tool, search)}>Open the pinned version</Link>
              </p>
            ) : null}
            <p className="mt-3 max-w-3xl text-sm leading-6">{tool.summary}</p>
          </div>
          <div role="tablist" aria-label="Tool sections" className="flex flex-wrap gap-1" onKeyDown={(event) => onTabKey(event, tab, setTab)}>
            {TABS.map((item) => (
              <button
                key={item}
                id={`tab-${item}`}
                type="button"
                role="tab"
                aria-selected={tab === item}
                aria-controls={`panel-${item}`}
                tabIndex={tab === item ? 0 : -1}
                className={`rounded-md px-3 py-1.5 text-sm capitalize ${tab === item ? 'bg-navy text-white' : 'bg-card text-navy'}`}
                onClick={() => setTab(item)}
              >
                {item}
              </button>
            ))}
          </div>
          <div role="tabpanel" id={`panel-${tab}`} aria-labelledby={`tab-${tab}`} className="rounded-md border border-line bg-card p-4">
            {tab === 'overview' && doc ? <Overview doc={doc} tool={tool} validation={validation?.state ?? 'not-provided'} /> : null}
            {tab === 'contract' && schema ? (
              <ContractPanel tool={tool} schema={schema} config={config} onChange={setConfig} onInvalid={setFormInvalid} />
            ) : null}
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
          </div>
          <div>
            <button type="button" aria-pressed={rawOpen} className="text-sm text-teal" onClick={() => setRawOpen((open) => !open)}>
              {rawOpen ? 'Hide raw metadata' : 'Show raw metadata'}
            </button>
            {rawOpen ? <pre id="raw-metadata" className="mt-2 overflow-auto rounded-md bg-paper p-3 font-mono text-xs">{JSON.stringify(tool.ref, null, 2)}</pre> : null}
          </div>
        </div>
        <aside className="order-1 h-fit space-y-3 rounded-md border border-line bg-card p-4 lg:order-2">
          <h2 className="text-sm font-semibold text-navy">This version</h2>
          <p className="font-mono text-xs">{tool.ref.version}</p>
          <p className="text-sm">Maturity: {tool.maturity}</p>
          <p className="text-sm">Scientific validation: {validation?.state ?? 'not-provided'}</p>
          <div className="flex flex-col gap-2">
            {runnable && artifact ? (
              <button
                type="button"
                className="rounded-md bg-teal px-3 py-2 text-sm font-semibold text-white aria-disabled:opacity-50"
                aria-disabled={busy || formInvalid || errors.length > 0}
                onClick={() => {
                  if (busy || formInvalid || errors.length > 0 || !selected || !expectation) return;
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
                Run example
              </button>
            ) : null}
            {!runnable && downloadable ? (
              <a className="rounded-md bg-teal px-3 py-2 text-center text-sm font-semibold text-white" href={catalogAssetUrl(downloadable.asset.path)} download>
                Download {downloadable.asset.path.split('/').pop()}
              </a>
            ) : null}
            {!runnable && !downloadable ? (
              <button type="button" className="rounded-md bg-teal px-3 py-2 text-sm font-semibold text-white" onClick={() => setTab('contract')}>Read contract</button>
            ) : null}
            <button type="button" className="rounded-md border border-line px-3 py-2 text-sm disabled:opacity-50" disabled={!busy} onClick={workbench.cancel}>Cancel</button>
          </div>
          {formInvalid || errors.length > 0 ? <p className="text-sm text-warn">{errors[0] ?? 'Fix the configuration before running.'}</p> : null}
          <p role="status" className="text-sm">{workbench.view.summary}</p>
          <label className="block text-sm font-medium text-navy" htmlFor="version-switch">Version
            <select
              id="version-switch"
              className="mt-1 w-full rounded-md border border-line px-2 py-1.5 text-sm font-normal"
              value={tool.ref.version}
              onChange={(event) => {
                const next = new URLSearchParams(search);
                next.delete('example');
                window.location.assign(`/tools/${tool.ref.id}/versions/${event.target.value}?${next.toString()}`);
              }}
            >
              {toolVersions(catalog, tool.ref.id).map((item) => <option key={item.ref.version} value={item.ref.version}>{item.ref.version}</option>)}
            </select>
          </label>
        </aside>
      </div>
    </div>
  );
}

function Overview({ doc, tool, validation }: { doc: ToolDoc; tool: ToolVersion; validation: string }) {
  return (
    <div className="space-y-4 text-sm leading-6">
      <p>{doc.whenToUse}</p>
      <h2 className="font-semibold text-navy">When not to use it</h2>
      <p>{doc.whenNotToUse}</p>
      <h2 className="font-semibold text-navy">Assumptions</h2>
      <ul className="list-disc pl-5">{doc.assumptions.map((item) => <li key={item}>{item}</li>)}</ul>
      <h2 className="font-semibold text-navy">Limitations</h2>
      <ul className="list-disc pl-5">{doc.limitations.map((item) => <li key={item}>{item}</li>)}</ul>
      <h2 className="font-semibold text-navy">References</h2>
      <ul className="space-y-1">{doc.references.map((item) => <li key={item.label}><span className="font-medium">{item.label}.</span> {item.note}</li>)}</ul>
      <p>Inputs: {tool.inputs.map((port) => port.name).join(', ') || 'none'}. Outputs: {tool.outputs.map((port) => port.name).join(', ') || 'none'}.</p>
      <p>Scientific validation: {validation}.</p>
      <Markdown source={doc.markdown} />
    </div>
  );
}

function ContractPanel({
  tool,
  schema,
  config,
  onChange,
  onInvalid,
}: {
  tool: ToolVersion;
  schema: ConfigSchema;
  config: Record<string, unknown>;
  onChange: (config: Record<string, unknown>) => void;
  onInvalid: (invalid: boolean) => void;
}) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  return (
    <div className="space-y-5">
      <PortTable title="Inputs" ports={tool.inputs} />
      <PortTable title="Outputs" ports={tool.outputs} />
      <h2 className="font-semibold text-navy">Scientific parameters</h2>
      <ParameterForm schema={schema} config={config} resetKey={refKey(tool.ref)} onChange={onChange} onInvalid={onInvalid} />
      <button type="button" className="text-sm text-teal" onClick={() => downloadJson(`${tool.ref.id}-${tool.ref.version}-defaults.json`, tool.resolvedDefaults)}>Export defaults</button>
      <h2 className="font-semibold text-navy">Execution settings</h2>
      <p className="text-sm">Site policy caps a run at {sitePolicy.executeTimeoutMs / 1000} seconds, inputs at 5 MiB, and module plus assets at 50 MiB. These are not scientific parameters. The calibration arena is 64 KiB.</p>
    </div>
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
  if (!props.selected) return <p className="text-sm">No examples are published for this version.</p>;
  const provenance = state.status === 'ready'
    ? state.catalog.documents.provenance.find((item) => item.id === props.selected?.fixtureProvenanceRef)
    : undefined;
  return (
    <div className="space-y-4">
      <label className="block text-sm font-medium text-navy" htmlFor="example-select">Example
        <select id="example-select" className="mt-1 w-full rounded-md border border-line px-2 py-1.5 text-sm font-normal" value={props.selected.id} onChange={(event) => props.onSelect(event.target.value)}>
          {props.examples.map((example) => <option key={example.id} value={example.id}>{example.label}</option>)}
        </select>
      </label>
      <p className="text-sm">{props.selected.executableArtifactId ? 'Executable fixture.' : 'Recorded example. This site does not execute a tool for it.'}</p>
      <p className="text-sm text-muted">{provenance?.summary}</p>
      <p className="text-sm">Fixture size: {props.selected.input.bytes} bytes. SHA-256 <span className="font-mono text-xs">{props.selected.input.sha256}</span></p>
      <pre className="overflow-auto rounded-md bg-paper p-3 font-mono text-xs">{preview}</pre>
      {props.selected.input.redistribution === 'allowed' ? (
        <a className="text-sm text-teal" href={catalogAssetUrl(props.selected.input.path)} download>Download fixture</a>
      ) : <p className="text-sm">Public distribution is disabled until redistribution is reviewed.</p>}
      {props.schema ? <ParameterForm schema={props.schema} config={props.config} resetKey={props.selected.id} onChange={props.onChange} onInvalid={props.onInvalid} /> : null}
      <p className="text-sm">Execution timeout for this example: {props.budget / 1000} seconds. This is not a scientific parameter.</p>
      {props.expectation?.kind === 'not-applicable' ? <p className="text-sm">Comparison not applicable. {props.expectation.summary}</p> : null}
      <button
        type="button"
        className="text-sm text-teal"
        onClick={() => props.onChange({ ...props.tool.resolvedDefaults, ...props.selected?.config })}
      >
        Reset example
      </button>
      <h2 className="font-semibold text-navy">Observed output</h2>
      {props.view.previewTruncated ? <p className="text-sm">Preview truncated to 1 MiB. The comparison used the full output.</p> : null}
      <pre aria-label="Observed output" className="min-h-16 overflow-auto rounded-md bg-paper p-3 font-mono text-xs">{props.view.preview || 'No output yet.'}</pre>
      {props.view.comparison?.status === 'failed' ? (
        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <caption className="mb-2 text-left font-medium text-navy">Comparison failed</caption>
            <thead><tr><th className="py-1 pr-3">Path</th><th className="py-1 pr-3">Expected</th><th className="py-1">Observed</th></tr></thead>
            <tbody>
              {props.view.comparison.differences.map((diff) => (
                <tr key={diff.path} className="border-t border-line">
                  <td className="py-1 pr-3 font-mono text-xs">{diff.path}</td>
                  <td className="py-1 pr-3 font-mono text-xs">{diff.expected}</td>
                  <td className="py-1 font-mono text-xs">{diff.observed}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {props.view.comparison.truncated ? <p className="text-sm">Difference list truncated.</p> : null}
        </div>
      ) : null}
      {props.view.comparison && props.view.comparison.status !== 'failed' ? <p className="text-sm font-medium text-navy">{props.view.comparison.summary}</p> : null}
      {props.view.phase === 'completed' || props.view.phase === 'failed' || props.view.phase === 'timed-out' ? (
        <button
          type="button"
          className="text-sm text-teal"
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
          Export browser run report
        </button>
      ) : null}
    </div>
  );
}

function ValidationPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const records = state.catalog.snapshot.evidence.filter((item) => tool.evidenceIds.includes(item.id));
  if (records.length === 0) {
    return <p className="text-sm">No evidence records are published for this version. Component conformance: not tested. Scientific validation: not provided.</p>;
  }
  return (
    <div className="space-y-4">
      <p className="text-sm">Passing a listed case is not universal correctness, clinical suitability, or scientific validation of a workflow.</p>
      {records.map((item) => (
        <article key={item.id} className="rounded-md border border-line p-3 text-sm">
          <h2 className="font-semibold text-navy">{item.id}</h2>
          <dl className="mt-2 grid gap-1">
            <div>Provenance: {item.provenance}. {item.provenance === 'illustrative' ? 'Illustrative timestamp, not a laboratory run.' : null}</div>
            <div>Component conformance: {item.outcome}.</div>
            <div>Compiled equivalence: {item.artifactSha256 ? `recorded for artifact ${item.artifactSha256}` : 'not tested'}.</div>
            <div>Reference: {item.reference.name} {item.reference.version}.</div>
            <div>Target: {item.target}. Suite: {item.suite.id} {item.suite.version}.</div>
            <div>Policy: {item.comparisonPolicyRef}.</div>
            <div className="font-mono text-xs">Fixture {item.fixtureSha256}</div>
            <div className="font-mono text-xs">Config {item.configSha256}</div>
            <div className="font-mono text-xs">Expected {item.expectedSha256}</div>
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
  if (records.length === 0) return <p className="text-sm">Not measured. This version has no benchmark records.</p>;
  return (
    <div className="space-y-4">
      {records.map((item) => (
        <article key={item.id} className="text-sm">
          <h2 className="font-semibold text-navy">{item.status === 'illustrative' ? 'Illustrative data' : 'Not measured'}</h2>
          {item.note ? <p className="mt-1">{item.note}</p> : null}
          <table className="mt-2 w-full text-left">
            <caption className="sr-only">Benchmark fields</caption>
            <tbody>
              {(['workload', 'inputSize', 'machine', 'threads', 'buildSettings', 'method', 'repetitions', 'variability'] as const).map((key) => (
                <tr key={key} className="border-t border-line"><th className="py-1 pr-3 font-medium">{key}</th><td>{item[key]}</td></tr>
              ))}
            </tbody>
          </table>
        </article>
      ))}
    </div>
  );
}

function DownloadsPanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const artifacts = state.catalog.snapshot.artifacts.filter((item) => tool.artifactIds.includes(item.id));
  if (artifacts.length === 0) return <p className="text-sm">No artifacts are published for this version.</p>;
  return (
    <div className="space-y-4">
      {artifacts.map((artifact) => {
        const manifest = state.catalog.documents.manifests.find((item) => item.id === artifact.buildManifestRef);
        const filename = artifact.asset.path.split('/').pop();
        return (
          <article key={artifact.id} className="rounded-md border border-line p-3 text-sm">
            <h2 className="font-semibold text-navy">{filename}</h2>
            <p>Target {artifact.target}. Interface {artifact.interface}.</p>
            <p>{artifact.asset.bytes} bytes. <span className="font-mono text-xs">{artifact.asset.sha256}</span></p>
            <p>{manifest?.summary}</p>
            {artifact.demoAdapterId ? <p>Browser adapter: {artifact.demoAdapterId}.</p> : <p>No browser adapter supports target {artifact.target}.</p>}
            {artifact.asset.redistribution === 'allowed' ? (
              <a className="text-teal" href={catalogAssetUrl(artifact.asset.path)} download>Download {filename}</a>
            ) : (
              <p>Public distribution is disabled until redistribution is reviewed. No download is offered.</p>
            )}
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
    <div>
      <h2 className="font-semibold text-navy">{title}</h2>
      {ports.length === 0 ? <p className="text-sm">None.</p> : (
        <table className="mt-2 w-full text-left text-sm">
          <caption className="sr-only">{title}</caption>
          <thead><tr><th className="py-1 pr-3">Port</th><th className="py-1 pr-3">Type</th><th className="py-1">Semantic contract</th></tr></thead>
          <tbody>
            {ports.map((port) => {
              const semantic = state.catalog.documents.semanticContracts.find((item) => item.id === port.semanticContractRef);
              return (
                <tr key={port.name} className="border-t border-line">
                  <td className="py-1 pr-3 font-mono text-xs">{port.name}{port.required ? '' : ' (optional)'}</td>
                  <td className="py-1 pr-3 font-mono text-xs">{port.type.id} {port.type.version}</td>
                  <td className="py-1">{semantic?.summary}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      )}
    </div>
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
  return <p className="mt-2">{note}</p>;
}

function useAssetText(asset: Asset | undefined): string {
  const path = asset?.path ?? '';
  const sha = asset?.sha256 ?? '';
  const allowed = asset?.redistribution === 'allowed';
  const [loaded, setLoaded] = useState<{ key: string; text: string } | null>(null);
  useEffect(() => {
    if (!asset || !allowed) return;
    let cancelled = false;
    const key = `${path}:${sha}`;
    fetchCatalogAsset(asset)
      .then((bytes) => {
        if (cancelled) return;
        const raw = new TextDecoder().decode(bytes);
        setLoaded({ key, text: raw.length > 8000 ? `${raw.slice(0, 8000)}\n… Preview truncated.` : raw });
      })
      .catch((error: unknown) => {
        if (!cancelled) setLoaded({ key, text: error instanceof Error ? error.message : 'Preview failed to load.' });
      });
    return () => {
      cancelled = true;
    };
  }, [asset, path, sha, allowed]);
  if (!asset) return '';
  if (!allowed) return 'Public distribution is disabled until redistribution is reviewed.';
  const key = `${path}:${sha}`;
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

function onTabKey(event: ReactKeyboardEvent, tab: Tab, setTab: (tab: Tab) => void) {
  const index = TABS.indexOf(tab);
  let next = tab;
  if (event.key === 'ArrowRight') next = TABS[(index + 1) % TABS.length] ?? tab;
  else if (event.key === 'ArrowLeft') next = TABS[(index - 1 + TABS.length) % TABS.length] ?? tab;
  else if (event.key === 'Home') next = TABS[0];
  else if (event.key === 'End') next = TABS[TABS.length - 1] ?? tab;
  else return;
  event.preventDefault();
  setTab(next);
  document.getElementById(`tab-${next}`)?.focus();
}
