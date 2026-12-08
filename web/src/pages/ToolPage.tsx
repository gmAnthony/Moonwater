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
import { StatusBadge } from '../components/design.tsx';
import { maturityKind, outcomeKind } from '../components/status.ts';
import { downloadJson } from '../components/download.ts';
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
    return <p className="mw-prose">This tool is not in snapshot {catalog.snapshot.snapshotId}.</p>;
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

  return (
    <div className="space-y-4">
      <p className="mw-callout">
        {isFixtureRecord
          ? 'Development fixture. Not a released Moonwater tool. Not scientifically validated.'
          : 'Experimental Moonwater microtool in a development snapshot. Not a released version. Not scientifically validated.'}
      </p>
      {tool.maturity === 'deprecated' ? (
        <p className="mw-callout mw-callout-fail">Deprecated. Historical records on this version do not apply to other releases.</p>
      ) : null}
      <div className="grid gap-6 lg:grid-cols-[minmax(0,1fr)_16rem]">
        <div className="order-2 min-w-0 space-y-6 lg:order-1">
          <div className="mw-measure">
            <p className="mw-muted">{tool.ref.id}</p>
            <h1 className="mw-title mt-1">{tool.name}</h1>
            <p className="mw-muted mt-2">{pinned ? 'Pinned version' : 'Default version'} {tool.ref.version}</p>
            {!pinned ? (
              <p className="mw-prose mt-2">
                This URL tracks the default version.{' '}
                <Link className="mw-link" to={versionHref(tool, search)}>Open the pinned version</Link>
              </p>
            ) : null}
            <p className="mw-prose mt-3">{tool.summary}</p>
          </div>
          <div role="tablist" aria-label="Tool sections" className="mw-tabs" onKeyDown={(event) => onTabKey(event, tab, setTab)}>
            {TABS.map((item) => (
              <button
                key={item}
                id={`tab-${item}`}
                type="button"
                role="tab"
                aria-selected={tab === item}
                aria-controls={`panel-${item}`}
                tabIndex={tab === item ? 0 : -1}
                className="mw-tab"
                onClick={() => setTab(item)}
              >
                {item}
              </button>
            ))}
          </div>
          <div role="tabpanel" id={`panel-${tab}`} aria-labelledby={`tab-${tab}`} className="mw-panel p-4">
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
          </div>
          <div>
            <button type="button" aria-pressed={rawOpen} className="mw-btn-text" onClick={() => setRawOpen((open) => !open)}>
              {rawOpen ? 'Hide raw metadata' : 'Show raw metadata'}
            </button>
            {rawOpen ? <pre id="raw-metadata" className="mw-code mt-2">{JSON.stringify(tool.ref, null, 2)}</pre> : null}
          </div>
        </div>
        <aside className="mw-panel order-1 h-fit space-y-3 p-4 lg:order-2">
          <h2 className="mw-label">This version</h2>
          <p><span className="mw-chip">{tool.ref.version}</span></p>
          <p className="mw-prose">Maturity: <StatusBadge kind={maturityKind(tool.maturity)}>{tool.maturity}</StatusBadge></p>
          <p className="mw-prose">Scientific validation: {validation?.state ?? 'not-provided'}</p>
          <div className="flex flex-col gap-2">
            {runnable && artifact ? (
              <button
                type="button"
                className="mw-btn mw-btn-primary"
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
              <a className="mw-btn mw-btn-primary" href={catalogAssetUrl(downloadable.asset.path)} download>
                Download {downloadable.asset.path.split('/').pop()}
              </a>
            ) : null}
            {!runnable && !downloadable ? (
              <button type="button" className="mw-btn mw-btn-primary" onClick={() => setTab('contract')}>Read contract</button>
            ) : null}
            <button type="button" className="mw-btn mw-btn-quiet" disabled={!busy} onClick={workbench.cancel}>Cancel</button>
          </div>
          {formInvalid || errors.length > 0 ? <p className="mw-prose text-fail">{errors[0] ?? 'Fix the configuration before running.'}</p> : null}
          <p role="status" className="mw-prose">{workbench.view.summary}</p>
          <div>
          <label className="mw-label" htmlFor="version-switch">Version</label>
            <select
              id="version-switch"
              className="mw-field"
              value={tool.ref.version}
              onChange={(event) => {
                const next = new URLSearchParams(search);
                next.delete('example');
                window.location.assign(`/tools/${tool.ref.id}/versions/${event.target.value}?${next.toString()}`);
              }}
            >
              {toolVersions(catalog, tool.ref.id).map((item) => <option key={item.ref.version} value={item.ref.version}>{item.ref.version}</option>)}
            </select>
          </div>
        </aside>
      </div>
    </div>
  );
}

function Overview({ doc, tool, validation }: { doc: ToolDoc; tool: ToolVersion; validation: string }) {
  return (
    <div className="mw-prose space-y-4">
      <p>{doc.whenToUse}</p>
      <h2 className="mw-section">When not to use it</h2>
      <p>{doc.whenNotToUse}</p>
      <h2 className="mw-section">Assumptions</h2>
      <ul className="list-disc pl-5">{doc.assumptions.map((item) => <li key={item}>{item}</li>)}</ul>
      <h2 className="mw-section">Limitations</h2>
      <ul className="list-disc pl-5">{doc.limitations.map((item) => <li key={item}>{item}</li>)}</ul>
      <h2 className="mw-section">References</h2>
      <ul className="space-y-1">{doc.references.map((item) => <li key={item.label}><span className="font-medium">{item.label}.</span> {item.note}</li>)}</ul>
      <p>Inputs: {tool.inputs.map((port) => port.name).join(', ') || 'none'}. Outputs: {tool.outputs.map((port) => port.name).join(', ') || 'none'}.</p>
      <p>Scientific validation: {validation}.</p>
      <Markdown source={doc.markdown} />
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
    <div className="space-y-5">
      <PortTable title="Inputs" ports={tool.inputs} />
      <PortTable title="Outputs" ports={tool.outputs} />
      {complexity ? (
        <div className="space-y-2">
          <h2 className="mw-section">Complexity</h2>
          <p className="mw-muted">Analytical time and memory scaling contract (separate from measured benchmarks).</p>
          <div className="mw-table-wrap">
            <table className="mw-table">
              <caption className="sr-only">Time and space complexity</caption>
              <tbody>
                <tr><th>Time</th><td className="mw-numeric">{complexity.time}</td></tr>
                <tr><th>Space (RAM)</th><td className="mw-numeric">{complexity.space}</td></tr>
                <tr>
                  <th>Variables</th>
                  <td>
                    <ul className="list-disc space-y-1 pl-5">
                      {complexity.variables.map((item) => <li key={item} className="mw-numeric">{item}</li>)}
                    </ul>
                  </td>
                </tr>
                <tr><th>Notes</th><td>{complexity.note}</td></tr>
              </tbody>
            </table>
          </div>
        </div>
      ) : null}
      <h2 className="mw-section">Scientific parameters</h2>
      <ParameterForm schema={schema} config={config} resetKey={refKey(tool.ref)} onChange={onChange} onInvalid={onInvalid} />
      <button type="button" className="mw-btn-text" onClick={() => downloadJson(`${tool.ref.id}-${tool.ref.version}-defaults.json`, tool.resolvedDefaults)}>Export defaults</button>
      <h2 className="mw-section">Execution settings</h2>
      <p className="mw-prose">
        Site policy caps a browser run at {sitePolicy.executeTimeoutMs / 1000} seconds, inputs at 5 MiB, and module plus assets at 50 MiB.
        These are execution settings, not scientific parameters.
        {tool.ref.id === 'dev.byte-census' ? ' The calibration arena is 64 KiB.' : ''}
      </p>
    </div>
  );
}

function SourcePanel({ tool }: { tool: ToolVersion }) {
  const state = useCatalog();
  if (state.status !== 'ready') return null;
  const files = tool.sourceFiles ?? [];
  if (files.length === 0) {
    return <p className="mw-prose">No copyable source files are published for this version.</p>;
  }
  return (
    <div className="mw-prose space-y-5">
      <p>
        Inspect and copy the exact versioned Rust source directly into your project. Upstream Moonwater conformance evidence applies only to the unmodified version{' '}
        <span className="mw-numeric">{tool.ref.version}</span>.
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
    <article className="mw-panel space-y-3 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 className="mw-section mw-numeric">{filename}</h2>
          <p className="mw-muted">
            <span className="mw-numeric">{asset.bytes} bytes</span>
            {licenseName ? ` · ${licenseName}` : ''}
            {' · SHA-256 '}
            <span className="mw-numeric">{asset.sha256}</span>
          </p>
        </div>
        {asset.redistribution === 'allowed' ? (
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              className="mw-btn mw-btn-primary"
              disabled={!ready}
              onClick={() => void copySource()}
            >
              {copied === 'copied' ? 'Copied source' : 'Copy source'}
            </button>
            <a className="mw-link" href={catalogAssetUrl(asset.path)} download={filename}>
              Download {filename}
            </a>
          </div>
        ) : null}
      </div>
      {copied === 'failed' ? <p className="mw-muted">Clipboard access was unavailable. Use Download {filename} instead.</p> : null}
      <pre aria-label={`Source code for ${filename}`} className="mw-code max-h-[32rem] overflow-auto">{text}</pre>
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
  if (!props.selected) return <p className="mw-prose">No examples are published for this version.</p>;
  const provenance = state.status === 'ready'
    ? state.catalog.documents.provenance.find((item) => item.id === props.selected?.fixtureProvenanceRef)
    : undefined;
  return (
    <div className="space-y-4">
      <div>
        <label className="mw-label" htmlFor="example-select">Example</label>
        <select id="example-select" className="mw-field" value={props.selected.id} onChange={(event) => props.onSelect(event.target.value)}>
          {props.examples.map((example) => <option key={example.id} value={example.id}>{example.label}</option>)}
        </select>
      </div>
      <p className="mw-prose">{props.selected.executableArtifactId ? 'Executable fixture.' : 'Recorded example. This site does not execute a tool for it.'}</p>
      <p className="mw-muted">{provenance?.summary}</p>
      <p className="mw-prose">Fixture size: <span className="mw-numeric">{props.selected.input.bytes} bytes</span>. SHA-256 <span className="mw-numeric">{props.selected.input.sha256}</span></p>
      <pre className="mw-code">{preview}</pre>
      {props.selected.input.redistribution === 'allowed' ? (
        <a className="mw-link" href={catalogAssetUrl(props.selected.input.path)} download>Download fixture</a>
      ) : <p className="mw-prose">Public distribution is disabled until redistribution is reviewed.</p>}
      {props.schema ? <ParameterForm schema={props.schema} config={props.config} resetKey={props.selected.id} onChange={props.onChange} onInvalid={props.onInvalid} /> : null}
      <p className="mw-prose">Execution timeout for this example: <span className="mw-numeric">{props.budget / 1000} seconds</span>. This is not a scientific parameter.</p>
      {props.expectation?.kind === 'not-applicable' ? <p className="mw-prose">Comparison not applicable. {props.expectation.summary}</p> : null}
      <button
        type="button"
        className="mw-btn-text"
        onClick={() => props.onChange({ ...props.tool.resolvedDefaults, ...props.selected?.config })}
      >
        Reset example
      </button>
      <h2 className="mw-section">Observed output</h2>
      {props.view.previewTruncated ? <p className="mw-prose">Preview truncated to 1 MiB. The comparison used the full output.</p> : null}
      <pre aria-label="Observed output" className="mw-code min-h-16">{props.view.preview || 'No output yet.'}</pre>
      {props.view.comparison?.status === 'failed' ? (
        <div className="space-y-2">
          <p className="mw-prose flex items-center gap-2"><StatusBadge kind="fail">fail</StatusBadge> Comparison failed</p>
          <div className="mw-table-wrap">
          <table className="mw-table">
            <caption className="sr-only">Comparison failed</caption>
            <thead><tr><th>Path</th><th>Expected</th><th>Observed</th></tr></thead>
            <tbody>
              {props.view.comparison.differences.map((diff) => (
                <tr key={diff.path}>
                  <td className="mw-numeric">{diff.path}</td>
                  <td className="mw-numeric">{diff.expected}</td>
                  <td className="mw-numeric">{diff.observed}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {props.view.comparison.truncated ? <p className="mw-prose">Difference list truncated.</p> : null}
          </div>
        </div>
      ) : null}
      {props.view.comparison && props.view.comparison.status !== 'failed' ? (
        <p className="mw-prose flex items-center gap-2">
          <StatusBadge kind={props.view.comparison.status === 'passed' ? 'pass' : 'skip'}>
            {props.view.comparison.status === 'passed' ? 'pass' : 'skip'}
          </StatusBadge>
          {props.view.comparison.summary}
        </p>
      ) : null}
      {props.view.phase === 'completed' || props.view.phase === 'failed' || props.view.phase === 'timed-out' ? (
        <button
          type="button"
          className="mw-btn-text"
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
    return <p className="mw-prose">No evidence records are published for this version. Component conformance: not tested. Scientific validation: not provided.</p>;
  }
  return (
    <div className="mw-prose space-y-4">
      <p>Passing a listed case is not universal correctness, clinical suitability, or scientific validation of a workflow.</p>
      {records.map((item) => (
        <article key={item.id} className="mw-panel p-4">
          <h2 className="mw-section">{item.id}</h2>
          <dl className="mt-2 grid gap-1">
            <div>Provenance: {item.provenance}. {item.provenance === 'illustrative' ? 'Illustrative timestamp, not a laboratory run.' : null}</div>
            <div className="flex flex-wrap items-center gap-2">Component conformance: <StatusBadge kind={outcomeKind(item.outcome)}>{item.outcome}</StatusBadge>.</div>
            <div>Compiled equivalence: {item.artifactSha256 ? `recorded for artifact ${item.artifactSha256}` : 'not tested'}.</div>
            <div>Reference: {item.reference.name} {item.reference.version}.</div>
            <div>Target: {item.target}. Suite: {item.suite.id} {item.suite.version}.</div>
            <div>Policy: {item.comparisonPolicyRef}.</div>
            <div className="mw-numeric">Fixture {item.fixtureSha256}</div>
            <div className="mw-numeric">Config {item.configSha256}</div>
            <div className="mw-numeric">Expected {item.expectedSha256}</div>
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
  if (records.length === 0) return <p className="mw-prose">Not measured. This version has no benchmark records.</p>;
  return (
    <div className="mw-prose space-y-4">
      {records.map((item) => (
        <article key={item.id}>
          <h2 className="mw-section">{item.status === 'illustrative' ? 'Illustrative data' : 'Not measured'}</h2>
          {item.note ? <p className="mt-1">{item.note}</p> : null}
          <div className="mw-table-wrap mt-2">
            <table className="mw-table mw-table-ids">
              <caption className="sr-only">Benchmark fields</caption>
              <tbody>
                {(['workload', 'inputSize', 'machine', 'threads', 'buildSettings', 'method', 'repetitions', 'variability'] as const).map((key) => (
                  <tr key={key}><th>{key}</th><td>{item[key]}</td></tr>
                ))}
              </tbody>
            </table>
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
  if (artifacts.length === 0) return <p className="mw-prose">No artifacts are published for this version.</p>;
  return (
    <div className="mw-prose space-y-4">
      {artifacts.map((artifact) => {
        const manifest = state.catalog.documents.manifests.find((item) => item.id === artifact.buildManifestRef);
        const filename = artifact.asset.path.split('/').pop();
        return (
          <article key={artifact.id} className="mw-panel p-4">
            <h2 className="mw-section">{filename}</h2>
            <p>Target {artifact.target}. Interface {artifact.interface}.</p>
            <p><span className="mw-numeric">{artifact.asset.bytes} bytes</span>. <span className="mw-numeric">{artifact.asset.sha256}</span></p>
            <p>{manifest?.summary}</p>
            {artifact.demoAdapterId ? <p>Browser adapter: {artifact.demoAdapterId}.</p> : <p>No browser adapter supports target {artifact.target}.</p>}
            {artifact.asset.redistribution === 'allowed' ? (
              <a className="mw-link" href={catalogAssetUrl(artifact.asset.path)} download>Download {filename}</a>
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
      <h2 className="mw-section">{title}</h2>
      {ports.length === 0 ? <p className="mw-prose">None.</p> : (
        <div className="mw-table-wrap mt-2">
          <table className="mw-table">
            <caption className="sr-only">{title}</caption>
            <thead><tr><th>Port</th><th>Type</th><th>Semantic contract</th></tr></thead>
            <tbody>
              {ports.map((port) => {
                const semantic = state.catalog.documents.semanticContracts.find((item) => item.id === port.semanticContractRef);
                return (
                  <tr key={port.name}>
                    <td className="mw-numeric">{port.name}{port.required ? '' : ' (optional)'}</td>
                    <td className="mw-numeric">{port.type.id} {port.type.version}</td>
                    <td>{semantic?.summary}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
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
