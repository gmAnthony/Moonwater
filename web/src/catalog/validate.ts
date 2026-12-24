import { configErrors } from './config.ts';
import { canonicalJson, isDigest, sha256Hex } from './hash.ts';
import type {
  Catalog,
  CatalogSnapshot,
  Documents,
  Evidence,
  Example,
  SchemaField,
} from './types.ts';
import { KINDS, MATURITIES } from './types.ts';

export type ValidationResult = { ok: true; catalog: Catalog } | { ok: false; errors: string[] };

const ID = /^[a-z0-9][a-z0-9.-]{0,80}$/;
const VERSION = /^[A-Za-z0-9][A-Za-z0-9.+-]{0,40}$/;

export async function validateCatalog(
  snapshotValue: unknown,
  documentsValue: unknown,
  files?: Map<string, Uint8Array>,
): Promise<ValidationResult> {
  const errors: string[] = [];
  const snapshot = record(snapshotValue, 'snapshot', errors);
  const documents = record(documentsValue, 'documents', errors);
  if (!snapshot || !documents) return { ok: false, errors };

  allow(snapshot, 'snapshot', ['schemaVersion', 'snapshotId', 'publishedAt', 'tools', 'artifacts', 'examples', 'evidence'], errors);
  allow(documents, 'documents', [
    'schemaVersion', 'toolIndex', 'documentation', 'configSchemas', 'benchmarks', 'comparisonPolicies',
    'suites', 'manifests', 'provenance', 'licenses', 'semanticContracts', 'typeDocs', 'commandDocs',
    'adapters', 'recipes', 'executionBudgets', 'scientificValidation',
  ], errors);
  if (snapshot.schemaVersion !== '1') errors.push('snapshot.schemaVersion must be "1"');
  if (documents.schemaVersion !== '1') errors.push('documents.schemaVersion must be "1"');
  if (typeof snapshot.snapshotId !== 'string' || !ID.test(snapshot.snapshotId)) {
    errors.push('snapshot.snapshotId must be a lowercase catalog id');
  }
  if (typeof snapshot.publishedAt !== 'string' || Number.isNaN(Date.parse(snapshot.publishedAt))) {
    errors.push('snapshot.publishedAt must be an ISO timestamp');
  }

  const development = typeof snapshot.snapshotId === 'string' && snapshot.snapshotId.startsWith('dev-');
  const tools = array(snapshot.tools, 'snapshot.tools', errors);
  const artifacts = array(snapshot.artifacts, 'snapshot.artifacts', errors);
  const examples = array(snapshot.examples, 'snapshot.examples', errors);
  const evidence = array(snapshot.evidence, 'snapshot.evidence', errors);
  const docs = {
    documentation: array(documents.documentation, 'documents.documentation', errors),
    configSchemas: array(documents.configSchemas, 'documents.configSchemas', errors),
    benchmarks: array(documents.benchmarks, 'documents.benchmarks', errors),
    comparisonPolicies: array(documents.comparisonPolicies, 'documents.comparisonPolicies', errors),
    suites: array(documents.suites, 'documents.suites', errors),
    manifests: array(documents.manifests, 'documents.manifests', errors),
    provenance: array(documents.provenance, 'documents.provenance', errors),
    licenses: array(documents.licenses, 'documents.licenses', errors),
    semanticContracts: array(documents.semanticContracts, 'documents.semanticContracts', errors),
    typeDocs: array(documents.typeDocs, 'documents.typeDocs', errors),
    commandDocs: array(documents.commandDocs, 'documents.commandDocs', errors),
    adapters: array(documents.adapters, 'documents.adapters', errors),
    recipes: array(documents.recipes, 'documents.recipes', errors),
    executionBudgets: array(documents.executionBudgets, 'documents.executionBudgets', errors),
    scientificValidation: array(documents.scientificValidation, 'documents.scientificValidation', errors),
    toolIndex: array(documents.toolIndex, 'documents.toolIndex', errors),
  };

  const ids = new Set<string>();
  const claim = (id: string, path: string, checkPattern = true) => {
    if (checkPattern && !ID.test(id)) errors.push(`${path} id ${id} is not a catalog id`);
    if (ids.has(id)) errors.push(`${path} duplicates id ${id}`);
    ids.add(id);
  };

  const assets: { path: string; asset: Record<string, unknown> }[] = [];
  for (const [index, tool] of tools.entries()) {
    const path = `snapshot.tools[${index}]`;
    const row = record(tool, path, errors);
    if (!row) continue;
    allow(row, path, ['ref', 'name', 'summary', 'domain', 'kind', 'maturity', 'tags', 'inputs', 'outputs', 'documentationRef', 'configSchemaRef', 'resolvedDefaults', 'sourceFiles', 'exampleIds', 'evidenceIds', 'benchmarkIds', 'artifactIds'], errors);
    const ref = readRef(row.ref, `${path}.ref`, errors);
    if (ref) claim(`${ref.id}@${ref.version}`, path, false);
    stringField(row, path, 'name', errors);
    stringField(row, path, 'summary', errors);
    stringField(row, path, 'domain', errors);
    if (!KINDS.includes(row.kind as (typeof KINDS)[number])) errors.push(`${path}.kind is not a known kind`);
    if (!MATURITIES.includes(row.maturity as (typeof MATURITIES)[number])) errors.push(`${path}.maturity is not a known maturity`);
    if (development && row.maturity === 'released') errors.push(`${path} is marked released in a development snapshot`);
    stringList(row.tags, `${path}.tags`, errors);
    for (const [portIndex, port] of array(row.inputs, `${path}.inputs`, errors).entries()) checkPort(port, `${path}.inputs[${portIndex}]`, errors);
    for (const [portIndex, port] of array(row.outputs, `${path}.outputs`, errors).entries()) checkPort(port, `${path}.outputs[${portIndex}]`, errors);
    stringField(row, path, 'documentationRef', errors);
    stringField(row, path, 'configSchemaRef', errors);
    if (!isRecord(row.resolvedDefaults)) errors.push(`${path}.resolvedDefaults must be an object`);
    if (row.sourceFiles !== undefined) {
      for (const [srcIndex, src] of array(row.sourceFiles, `${path}.sourceFiles`, errors).entries()) {
        const checked = checkAsset(src, `${path}.sourceFiles[${srcIndex}]`, errors);
        if (checked) assets.push({ path: `${path}.sourceFiles[${srcIndex}]`, asset: checked });
      }
    }
    stringList(row.exampleIds, `${path}.exampleIds`, errors);
    stringList(row.evidenceIds, `${path}.evidenceIds`, errors);
    stringList(row.benchmarkIds, `${path}.benchmarkIds`, errors);
    stringList(row.artifactIds, `${path}.artifactIds`, errors);
  }

  const rememberAsset = (asset: unknown, path: string) => {
    const row = checkAsset(asset, path, errors);
    if (row) assets.push({ path, asset: row });
    return row;
  };

  for (const [index, artifact] of artifacts.entries()) {
    const path = `snapshot.artifacts[${index}]`;
    const row = record(artifact, path, errors);
    if (!row) continue;
    allow(row, path, ['id', 'subject', 'target', 'interface', 'asset', 'buildManifestRef', 'demoAdapterId'], errors);
    if (typeof row.id === 'string') claim(row.id, path);
    readRef(row.subject, `${path}.subject`, errors);
    stringField(row, path, 'target', errors);
    stringField(row, path, 'interface', errors);
    stringField(row, path, 'buildManifestRef', errors);
    if (row.demoAdapterId !== undefined) stringField(row, path, 'demoAdapterId', errors);
    rememberAsset(row.asset, `${path}.asset`);
  }

  for (const [index, example] of examples.entries()) {
    const path = `snapshot.examples[${index}]`;
    const row = record(example, path, errors);
    if (!row) continue;
    allow(row, path, ['id', 'subject', 'label', 'input', 'inputs', 'config', 'fixtureProvenanceRef', 'expected', 'comparisonPolicyRef', 'executableArtifactId'], errors);
    if (typeof row.id === 'string') claim(row.id, path);
    readRef(row.subject, `${path}.subject`, errors);
    stringField(row, path, 'label', errors);
    stringField(row, path, 'fixtureProvenanceRef', errors);
    if (row.comparisonPolicyRef !== undefined) stringField(row, path, 'comparisonPolicyRef', errors);
    if (row.executableArtifactId !== undefined) stringField(row, path, 'executableArtifactId', errors);
    if (!isRecord(row.config)) errors.push(`${path}.config must be an object`);
    const hasSingle = row.input !== undefined;
    const hasMulti = row.inputs !== undefined;
    if (hasSingle === hasMulti) {
      errors.push(`${path} must define exactly one of input or inputs`);
    } else if (hasSingle) {
      rememberAsset(row.input, `${path}.input`);
    } else {
      const portMap = record(row.inputs, `${path}.inputs`, errors);
      if (portMap) {
        const portNames = Object.keys(portMap);
        if (portNames.length === 0) errors.push(`${path}.inputs must define at least one port`);
        for (const portName of portNames) {
          if (portName.length === 0) errors.push(`${path}.inputs port name must be non-empty`);
          const val = portMap[portName];
          if (Array.isArray(val)) {
            if (val.length === 0) errors.push(`${path}.inputs.${portName} array must not be empty`);
            for (const [itemIdx, itemAsset] of val.entries()) {
              rememberAsset(itemAsset, `${path}.inputs.${portName}[${itemIdx}]`);
            }
          } else {
            rememberAsset(val, `${path}.inputs.${portName}`);
          }
        }
      }
    }
    if (row.expected !== undefined) rememberAsset(row.expected, `${path}.expected`);
  }

  for (const [index, item] of evidence.entries()) {
    const path = `snapshot.evidence[${index}]`;
    const row = record(item, path, errors);
    if (!row) continue;
    allow(row, path, ['id', 'subject', 'artifactSha256', 'configSha256', 'fixtureSha256', 'expectedSha256', 'reference', 'target', 'suite', 'comparisonPolicyRef', 'observedAt', 'outcome', 'provenance', 'details'], errors);
    if (typeof row.id === 'string') claim(row.id, path);
    readRef(row.subject, `${path}.subject`, errors);
    readRef(row.suite, `${path}.suite`, errors);
    digestField(row.configSha256, `${path}.configSha256`, errors);
    digestField(row.fixtureSha256, `${path}.fixtureSha256`, errors);
    digestField(row.expectedSha256, `${path}.expectedSha256`, errors);
    if (row.artifactSha256 !== undefined) digestField(row.artifactSha256, `${path}.artifactSha256`, errors);
    stringField(row, path, 'target', errors);
    stringField(row, path, 'comparisonPolicyRef', errors);
    if (typeof row.observedAt !== 'string' || Number.isNaN(Date.parse(row.observedAt))) errors.push(`${path}.observedAt must be an ISO timestamp`);
    if (!['passed', 'failed', 'passed-with-documented-divergences'].includes(String(row.outcome))) errors.push(`${path}.outcome is not a known outcome`);
    if (!['illustrative', 'publisher-recorded'].includes(String(row.provenance))) errors.push(`${path}.provenance is not publisher evidence or an illustrative record`);
    const reference = record(row.reference, `${path}.reference`, errors);
    if (reference) {
      allow(reference, `${path}.reference`, ['name', 'version', 'commandRef'], errors);
      stringField(reference, `${path}.reference`, 'name', errors);
      stringField(reference, `${path}.reference`, 'version', errors);
      stringField(reference, `${path}.reference`, 'commandRef', errors);
    }
    rememberAsset(row.details, `${path}.details`);
  }

  indexIds(docs.documentation, 'documents.documentation', claim, errors);
  const dataFlowMemoryClasses = new Set([
    'O(1)-streaming',
    'O(targets)-bounded-state',
    'full-reference-or-sort',
  ]);
  const dataFlowPortRoles = new Set([
    'stream-probe',
    'materialize-index',
    'materialize-all',
    'lockstep-stream',
  ]);
  const dataFlowEmissions = new Set([
    'incremental-records',
    'on-port-eof',
    'summary-at-finish',
    'early-prefix',
  ]);
  const dataFlowVolumes = new Set([
    'expanding',
    'preserving',
    'filtering',
    'fixed-summary',
  ]);
  const dataFlowWeights = new Set(['light', 'moderate', 'heavy']);
  for (const [index, entry] of docs.documentation.entries()) {
    const path = `documents.documentation[${index}]`;
    const row = record(entry, path, errors);
    if (!row) continue;
    if (row.complexity !== undefined) {
      const compPath = `${path}.complexity`;
      const comp = record(row.complexity, compPath, errors);
      if (comp) {
        allow(comp, compPath, ['summary', 'time', 'space', 'variables', 'note'], errors);
        stringField(comp, compPath, 'summary', errors);
        stringField(comp, compPath, 'time', errors);
        stringField(comp, compPath, 'space', errors);
        stringField(comp, compPath, 'note', errors);
        stringList(comp.variables, `${compPath}.variables`, errors);
        if (Array.isArray(comp.variables) && comp.variables.length === 0) {
          errors.push(`${compPath}.variables must define at least one variable`);
        }
      }
    }
    if (row.dataFlow !== undefined) {
      const dfPath = `${path}.dataFlow`;
      const df = record(row.dataFlow, dfPath, errors);
      if (df) {
        allow(
          df,
          dfPath,
          ['memoryClass', 'inputPorts', 'emission', 'pipelineBreaker', 'volumeProfile', 'computeWeight', 'hostGuidance'],
          errors,
        );
        stringField(df, dfPath, 'memoryClass', errors);
        const memClass = typeof df.memoryClass === 'string' ? df.memoryClass : undefined;
        if (memClass && !dataFlowMemoryClasses.has(memClass)) {
          errors.push(`${dfPath}.memoryClass invalid value "${memClass}"`);
        }
        stringField(df, dfPath, 'emission', errors);
        const emission = typeof df.emission === 'string' ? df.emission : undefined;
        if (emission && !dataFlowEmissions.has(emission)) {
          errors.push(`${dfPath}.emission invalid value "${emission}"`);
        }
        if (typeof df.pipelineBreaker !== 'boolean') {
          errors.push(`${dfPath}.pipelineBreaker must be boolean`);
        }
        stringField(df, dfPath, 'volumeProfile', errors);
        const volumeProfile = typeof df.volumeProfile === 'string' ? df.volumeProfile : undefined;
        if (volumeProfile && !dataFlowVolumes.has(volumeProfile)) {
          errors.push(`${dfPath}.volumeProfile invalid value "${volumeProfile}"`);
        }
        stringField(df, dfPath, 'computeWeight', errors);
        const computeWeight = typeof df.computeWeight === 'string' ? df.computeWeight : undefined;
        if (computeWeight && !dataFlowWeights.has(computeWeight)) {
          errors.push(`${dfPath}.computeWeight invalid value "${computeWeight}"`);
        }
        stringField(df, dfPath, 'hostGuidance', errors);
        const portsRaw = df.inputPorts;
        if (!Array.isArray(portsRaw) || portsRaw.length === 0) {
          errors.push(`${dfPath}.inputPorts must be a non-empty array`);
        } else {
          const seenPorts = new Set<string>();
          for (const [pIdx, pEntry] of portsRaw.entries()) {
            const portPath = `${dfPath}.inputPorts[${pIdx}]`;
            const pObj = record(pEntry, portPath, errors);
            if (!pObj) continue;
            allow(pObj, portPath, ['port', 'role'], errors);
            stringField(pObj, portPath, 'port', errors);
            const portName = typeof pObj.port === 'string' ? pObj.port : undefined;
            if (portName) {
              if (seenPorts.has(portName)) {
                errors.push(`${portPath}.port duplicate port "${portName}"`);
              }
              seenPorts.add(portName);
            }
            stringField(pObj, portPath, 'role', errors);
            const role = typeof pObj.role === 'string' ? pObj.role : undefined;
            if (role && !dataFlowPortRoles.has(role)) {
              errors.push(`${portPath}.role invalid value "${role}"`);
            }
          }
        }
      }
    }
  }
  indexIds(docs.configSchemas, 'documents.configSchemas', claim, errors);
  indexIds(docs.benchmarks, 'documents.benchmarks', claim, errors);
  for (const [index, entry] of docs.benchmarks.entries()) {
    const path = `documents.benchmarks[${index}]`;
    const row = record(entry, path, errors);
    if (!row) continue;
    allow(row, path, [
      'id', 'subject', 'workload', 'inputSize', 'machine', 'threads', 'buildSettings',
      'method', 'repetitions', 'variability', 'status', 'result', 'peakMemory', 'artifactSize', 'note', 'metrics',
    ], errors);
    if (row.metrics !== undefined) benchmarkMetrics(row.metrics, `${path}.metrics`, errors);
    if (!['not-measured', 'illustrative', 'measured'].includes(String(row.status))) {
      errors.push(`${path}.status must be not-measured, illustrative, or measured`);
    }
    if (row.status === 'measured') {
      stringField(row, path, 'result', errors);
    }
    if (row.result !== undefined) stringField(row, path, 'result', errors);
    if (row.peakMemory !== undefined) stringField(row, path, 'peakMemory', errors);
    if (row.artifactSize !== undefined) stringField(row, path, 'artifactSize', errors);
  }
  indexIds(docs.comparisonPolicies, 'documents.comparisonPolicies', claim, errors);
  indexIds(docs.suites, 'documents.suites', claim, errors);
  indexIds(docs.manifests, 'documents.manifests', claim, errors);
  indexIds(docs.provenance, 'documents.provenance', claim, errors);
  indexIds(docs.licenses, 'documents.licenses', claim, errors);
  indexIds(docs.semanticContracts, 'documents.semanticContracts', claim, errors);
  indexIds(docs.commandDocs, 'documents.commandDocs', claim, errors);
  indexIds(docs.adapters, 'documents.adapters', claim, errors);
  for (const [index, typeDoc] of docs.typeDocs.entries()) {
    const row = record(typeDoc, `documents.typeDocs[${index}]`, errors);
    if (!row) continue;
    if (typeof row.id === 'string' && typeof row.version === 'string') claim(`${row.id}@${row.version}`, `documents.typeDocs[${index}]`, false);
  }
  for (const [index, recipe] of docs.recipes.entries()) {
    const path = `documents.recipes[${index}]`;
    const row = record(recipe, path, errors);
    if (!row) continue;
    const ref = readRef(row.ref, `${path}.ref`, errors);
    if (ref) claim(`${ref.id}@${ref.version}`, path, false);
    if (development && row.maturity === 'released') errors.push(`${path} is marked released in a development snapshot`);
    if (development && row.scientificValidation === 'provided-with-scope') {
      errors.push(`${path} claims scientific validation in a development snapshot`);
    }
  }

  if (errors.length > 0) return { ok: false, errors };

  const catalog = { snapshot: snapshot as unknown as CatalogSnapshot, documents: documents as unknown as Documents };
  checkReferences(catalog, errors);
  checkRecipes(catalog, errors);
  await checkEvidenceBindings(catalog, errors);
  if (files) await checkFiles(assets, files, errors);
  if (errors.length > 0) return { ok: false, errors };
  return { ok: true, catalog };
}

function checkReferences(catalog: Catalog, errors: string[]) {
  const toolKeys = new Set(catalog.snapshot.tools.map((tool) => refKey(tool.ref)));
  const documentation = byId(catalog.documents.documentation);
  const schemas = byId(catalog.documents.configSchemas);
  const benchmarks = byId(catalog.documents.benchmarks);
  const policies = byId(catalog.documents.comparisonPolicies);
  const suites = new Set(catalog.documents.suites.map((suite) => refKey(suite)));
  const manifests = byId(catalog.documents.manifests);
  const provenance = byId(catalog.documents.provenance);
  const licenses = byId(catalog.documents.licenses);
  const semantics = byId(catalog.documents.semanticContracts);
  const types = new Set(catalog.documents.typeDocs.map((typeDoc) => refKey(typeDoc)));
  const commands = byId(catalog.documents.commandDocs);
  const adapters = byId(catalog.documents.adapters);
  const examples = byId(catalog.snapshot.examples);
  const evidence = byId(catalog.snapshot.evidence);
  const artifacts = byId(catalog.snapshot.artifacts);
  const listedExamples = new Set<string>();
  const listedEvidence = new Set<string>();
  const listedArtifacts = new Set<string>();

  for (const tool of catalog.snapshot.tools) {
    const key = refKey(tool.ref);
    const toolDoc = documentation.get(tool.documentationRef);
    if (!toolDoc) errors.push(`${key} documentationRef ${tool.documentationRef} is missing`);
    else if (toolDoc.dataFlow) {
      const dfPorts = new Set(toolDoc.dataFlow.inputPorts.map((item) => item.port));
      const toolPorts = new Set(tool.inputs.map((item) => item.name));
      for (const port of dfPorts) {
        if (!toolPorts.has(port)) {
          errors.push(`${key} dataFlow.inputPorts references undeclared input port "${port}"`);
        }
      }
      for (const port of toolPorts) {
        if (!dfPorts.has(port)) {
          errors.push(`${key} dataFlow.inputPorts is missing declared input port "${port}"`);
        }
      }
    }
    const schema = schemas.get(tool.configSchemaRef);
    if (!schema || !Array.isArray(schema.fields)) errors.push(`${key} configSchemaRef ${tool.configSchemaRef} is missing`);
    else {
      const defaults = Object.fromEntries(schema.fields.map((field) => [field.name, field.default]));
      if (canonicalJson(defaults) !== canonicalJson(tool.resolvedDefaults)) {
        errors.push(`${key} resolvedDefaults do not match schema defaults`);
      }
      for (const message of configErrors(schema, tool.resolvedDefaults)) errors.push(`${key} defaults: ${message}`);
      for (const field of schema.fields) checkFieldDefault(field, `${key} schema`, errors);
    }
    const validationRecords = catalog.documents.scientificValidation.filter((item) => item?.subject?.id && item.subject.version);
    if (!validationRecords.some((item) => refKey(item.subject) === key && item.state === 'not-provided')) {
      if (catalog.snapshot.snapshotId.startsWith('dev-')) errors.push(`${key} is missing an explicit not-provided scientific validation record`);
    }
    for (const id of tool.exampleIds) {
      listedExamples.add(id);
      const example = examples.get(id);
      if (!example) errors.push(`${key} example ${id} is missing`);
      else if (refKey(example.subject) !== key) errors.push(`example ${id} subject does not match ${key}`);
    }
    for (const id of tool.evidenceIds) {
      listedEvidence.add(id);
      const item = evidence.get(id);
      if (!item) errors.push(`${key} evidence ${id} is missing`);
      else if (refKey(item.subject) !== key) errors.push(`evidence ${id} is attached to ${key} but its subject is ${refKey(item.subject)}`);
    }
    for (const id of tool.benchmarkIds) {
      const benchmark = benchmarks.get(id);
      if (!benchmark) errors.push(`${key} benchmark ${id} is missing`);
      else if (refKey(benchmark.subject) !== key) errors.push(`benchmark ${id} subject does not match ${key}`);
    }
    for (const id of tool.artifactIds) {
      listedArtifacts.add(id);
      const artifact = artifacts.get(id);
      if (!artifact) errors.push(`${key} artifact ${id} is missing`);
      else if (refKey(artifact.subject) !== key) errors.push(`artifact ${id} subject does not match ${key}`);
    }
    for (const port of [...tool.inputs, ...tool.outputs]) {
      if (!types.has(refKey(port.type))) errors.push(`${key} port ${port.name} type ${refKey(port.type)} is missing`);
      if (!semantics.has(port.semanticContractRef)) errors.push(`${key} port ${port.name} semantic contract is missing`);
    }
    for (const src of tool.sourceFiles ?? []) {
      if (src.licenseRef && !licenses.has(src.licenseRef)) errors.push(`${key} source file license ${src.licenseRef} is missing`);
    }
  }

  for (const example of catalog.snapshot.examples) {
    if (!listedExamples.has(example.id)) errors.push(`example ${example.id} is not listed by its tool`);
    if (!toolKeys.has(refKey(example.subject))) errors.push(`example ${example.id} subject is not a tool version`);
    if (!provenance.has(example.fixtureProvenanceRef)) errors.push(`example ${example.id} provenance is missing`);
    if (example.comparisonPolicyRef && !policies.has(example.comparisonPolicyRef)) errors.push(`example ${example.id} policy is missing`);
    const tool = catalog.snapshot.tools.find((item) => refKey(item.ref) === refKey(example.subject));
    const schema = tool ? schemas.get(tool.configSchemaRef) : undefined;
    if (tool && schema) {
      for (const message of configErrors(schema, { ...tool.resolvedDefaults, ...example.config })) {
        errors.push(`example ${example.id}: ${message}`);
      }
    }
    if (tool && example.inputs) {
      const declaredPorts = new Map(tool.inputs.map((port) => [port.name, port]));
      for (const portName of Object.keys(example.inputs)) {
        if (!declaredPorts.has(portName)) {
          errors.push(`example ${example.id} references undeclared input port ${portName}`);
        }
      }
      for (const port of tool.inputs) {
        if (port.required && !(port.name in example.inputs)) {
          errors.push(`example ${example.id} is missing required input port ${port.name}`);
        }
      }
    }
    if (example.executableArtifactId) {
      const artifact = artifacts.get(example.executableArtifactId);
      if (!artifact) errors.push(`example ${example.id} executable artifact is missing`);
      else if (refKey(artifact.subject) !== refKey(example.subject)) errors.push(`example ${example.id} artifact belongs to another version`);
    }
    const inputAssets = example.inputs ? Object.values(example.inputs).flat() : example.input ? [example.input] : [];
    for (const asset of [...inputAssets, example.expected].filter((asset) => asset !== undefined)) {
      if (asset.licenseRef && !licenses.has(asset.licenseRef)) errors.push(`example ${example.id} license ${asset.licenseRef} is missing`);
    }
  }

  for (const item of catalog.snapshot.evidence) {
    if (!listedEvidence.has(item.id)) errors.push(`evidence ${item.id} is not listed by its tool`);
    if (!policies.has(item.comparisonPolicyRef)) errors.push(`evidence ${item.id} policy is missing`);
    if (!suites.has(refKey(item.suite))) errors.push(`evidence ${item.id} suite is missing`);
    if (!commands.has(item.reference.commandRef)) errors.push(`evidence ${item.id} command ref is missing`);
    const subjectArtifacts = catalog.snapshot.artifacts.filter((artifact) => refKey(artifact.subject) === refKey(item.subject));
    if (item.artifactSha256 && !subjectArtifacts.some((artifact) => artifact.asset.sha256 === item.artifactSha256)) {
      errors.push(`evidence ${item.id} artifact hash does not match an artifact of ${refKey(item.subject)}`);
    }
  }

  for (const artifact of catalog.snapshot.artifacts) {
    if (!listedArtifacts.has(artifact.id)) errors.push(`artifact ${artifact.id} is not listed by its tool`);
    if (!manifests.has(artifact.buildManifestRef)) errors.push(`artifact ${artifact.id} manifest is missing`);
    if (artifact.demoAdapterId && !adapters.has(artifact.demoAdapterId)) errors.push(`artifact ${artifact.id} adapter is missing`);
    if (artifact.asset.licenseRef && !licenses.has(artifact.asset.licenseRef)) errors.push(`artifact ${artifact.id} license is missing`);
  }

  const toolIds = new Set(catalog.snapshot.tools.map((tool) => tool.ref.id));
  for (const entry of catalog.documents.toolIndex) {
    if (!toolIds.has(entry.id)) errors.push(`tool index ${entry.id} is not in the snapshot`);
    if (!catalog.snapshot.tools.some((tool) => tool.ref.id === entry.id && tool.ref.version === entry.defaultVersion)) {
      errors.push(`tool index ${entry.id} default version ${entry.defaultVersion} is missing`);
    }
  }
  for (const id of toolIds) {
    if (!catalog.documents.toolIndex.some((entry) => entry.id === id)) errors.push(`tool ${id} has no default version`);
  }
  for (const budget of catalog.documents.executionBudgets) {
    if (!examples.has(budget.exampleId)) errors.push(`execution budget ${budget.exampleId} has no example`);
    if (!Number.isInteger(budget.timeoutMs) || budget.timeoutMs < 100 || budget.timeoutMs > 30_000) {
      errors.push(`execution budget ${budget.exampleId} must be from 100 through 30000 ms`);
    }
  }
}

async function checkEvidenceBindings(catalog: Catalog, errors: string[]) {
  for (const item of catalog.snapshot.evidence) {
    const candidates = catalog.snapshot.examples.filter((example) => refKey(example.subject) === refKey(item.subject));
    let matched = false;
    for (const example of candidates) {
      if (await evidenceMatchesExample(item, example)) matched = true;
    }
    if (!matched) errors.push(`evidence ${item.id} does not match an example of ${refKey(item.subject)}`);
  }
}

async function exampleFixtureSha256(example: Example): Promise<string | null> {
  if (example.input) return example.input.sha256;
  if (example.inputs) {
    const digestMap: Record<string, string> = {};
    for (const [port, asset] of Object.entries(example.inputs)) {
      if (Array.isArray(asset)) {
        digestMap[port] = await sha256Hex(
          new TextEncoder().encode(
            canonicalJson(asset.map((item) => ({ bytes: item.bytes, sha256: item.sha256 }))),
          ),
        );
      } else {
        digestMap[port] = asset.sha256;
      }
    }
    return sha256Hex(new TextEncoder().encode(canonicalJson(digestMap)));
  }
  return null;
}

async function evidenceMatchesExample(item: Evidence, example: Example): Promise<boolean> {
  if (!example.expected) return false;
  const fixtureSha = await exampleFixtureSha256(example);
  if (!fixtureSha || item.fixtureSha256 !== fixtureSha) return false;
  if (item.expectedSha256 !== example.expected.sha256) return false;
  if (item.comparisonPolicyRef !== example.comparisonPolicyRef) return false;
  try {
    const hash = await sha256Hex(new TextEncoder().encode(canonicalJson(example.config)));
    return hash === item.configSha256;
  } catch {
    return false;
  }
}

function resolveRecipeSemantic(semantic: string, config: Record<string, unknown>): string {
  if (semantic === 'semantic.genomics.plain-text-record-v1') {
    const fmt = typeof config.format === 'string' ? config.format : undefined;
    if (fmt === 'bed') return 'semantic.intervals.plain-text-bed3';
    if (fmt === 'vcf') return 'semantic.variants.plain-text-vcf4';
    if (fmt === 'gff') return 'semantic.annotations.gff3-or-gtf';
    if (fmt === 'chrom_sizes') return 'semantic.genomics.chrom-sizes';
  }
  if (semantic === 'semantic.inference.feature-table-v1' && config.format === 'bed_values') {
    return 'semantic.intervals.plain-text-bed3';
  }
  return semantic;
}

function checkRecipes(catalog: Catalog, errors: string[]) {
  for (const recipe of catalog.documents.recipes) {
    if (!Array.isArray(recipe.steps) || !Array.isArray(recipe.edges)) {
      errors.push(`recipe ${recipe.ref?.id ?? '(missing id)'} is missing steps or edges`);
      continue;
    }
    const steps = new Map(recipe.steps.map((step) => [step.id, step]));
    if (steps.size !== recipe.steps.length) errors.push(`recipe ${recipe.ref.id} has duplicate step ids`);
    const toolByStepId = new Map<string, Catalog['snapshot']['tools'][number]>();
    for (const step of recipe.steps) {
      const tool = catalog.snapshot.tools.find((item) => refKey(item.ref) === refKey(step.tool));
      if (!tool) errors.push(`recipe ${recipe.ref.id} step ${step.id} tool is missing`);
      else toolByStepId.set(step.id, tool);
    }

    const boundInputPorts = new Set<string>();
    if (recipe.inputs !== undefined) {
      if (!Array.isArray(recipe.inputs) || recipe.inputs.length === 0) {
        errors.push(`recipe ${recipe.ref.id} inputs must be a non-empty array when present`);
      } else {
        const inputContracts = new Map<string, { typeKey: string; semantic: string }>();
        for (const [idx, binding] of recipe.inputs.entries()) {
          if (typeof binding.name !== 'string' || binding.name.length === 0) {
            errors.push(`recipe ${recipe.ref.id} inputs[${idx}].name must be a non-empty string`);
            continue;
          }
          const targetStep = steps.get(binding.toStep);
          const targetTool = toolByStepId.get(binding.toStep);
          const targetPort = targetTool?.inputs.find((port) => port.name === binding.toPort);
          if (!targetTool || !targetPort) {
            errors.push(`recipe ${recipe.ref.id} input ${binding.name} does not match a declared step input port (${binding.toStep}.${binding.toPort})`);
            continue;
          }
          const targetConfig = targetStep ? { ...targetTool.resolvedDefaults, ...targetStep.config } : {};
          const typeKey = refKey(targetPort.type);
          const semantic = resolveRecipeSemantic(targetPort.semanticContractRef, targetConfig);
          const prevContract = inputContracts.get(binding.name);
          if (prevContract) {
            if (prevContract.typeKey !== typeKey || prevContract.semantic !== semantic) {
              errors.push(`recipe ${recipe.ref.id} input ${binding.name} fans out to incompatible target ports (${prevContract.typeKey}/${prevContract.semantic} vs ${typeKey}/${semantic})`);
            }
          } else {
            inputContracts.set(binding.name, { typeKey, semantic });
          }
          const portKey = `${binding.toStep}.${binding.toPort}`;
          if (boundInputPorts.has(portKey)) {
            errors.push(`recipe ${recipe.ref.id} binds ${portKey} multiple times`);
          }
          boundInputPorts.add(portKey);
        }
      }
    }

    for (const edge of recipe.edges) {
      const from = steps.get(edge.fromStep);
      const to = steps.get(edge.toStep);
      const fromTool = from ? toolByStepId.get(from.id) : undefined;
      const toTool = to ? toolByStepId.get(to.id) : undefined;
      const fromPort = fromTool?.outputs.find((port) => port.name === edge.fromPort);
      const toPort = toTool?.inputs.find((port) => port.name === edge.toPort);
      if (!fromPort || !toPort) {
        errors.push(`recipe ${recipe.ref.id} edge ${edge.fromStep}.${edge.fromPort} -> ${edge.toStep}.${edge.toPort} does not match declared ports`);
        continue;
      }
      const portKey = `${edge.toStep}.${edge.toPort}`;
      if (recipe.composition === 'compatible' && boundInputPorts.has(portKey)) {
        errors.push(`recipe ${recipe.ref.id} binds ${portKey} multiple times`);
      }
      boundInputPorts.add(portKey);
      const fromConfig = from && fromTool ? { ...fromTool.resolvedDefaults, ...from.config } : {};
      const toConfig = to && toTool ? { ...toTool.resolvedDefaults, ...to.config } : {};
      const fromSem = resolveRecipeSemantic(fromPort.semanticContractRef, fromConfig);
      const toSem = resolveRecipeSemantic(toPort.semanticContractRef, toConfig);
      const sameContract =
        refKey(fromPort.type) === refKey(toPort.type)
        && (
          fromSem === toSem
          || (
            refKey(toPort.type) === 'bytes@1'
            && toSem === 'semantic.io.raw-bytes'
          )
          || (
            fromSem === 'semantic.sequence.plain-text-fasta-or-fastq'
            && toSem === 'semantic.sequence.plain-text-fastq'
            && fromConfig.format === 'fastq'
          )
        );
      if (recipe.composition === 'compatible' && !sameContract) {
        errors.push(`recipe ${recipe.ref.id} says compatible, but ${edge.fromPort} and ${edge.toPort} do not share type and semantic contract`);
      }
    }

    if (recipe.composition === 'compatible' && Array.isArray(recipe.inputs) && recipe.inputs.length > 0) {
      for (const step of recipe.steps) {
        const tool = toolByStepId.get(step.id);
        if (!tool) continue;
        for (const port of tool.inputs) {
          const portKey = `${step.id}.${port.name}`;
          if (!boundInputPorts.has(portKey)) {
            errors.push(`recipe ${recipe.ref.id} leaves input port ${portKey} unbound`);
          }
        }
      }
    }

    if (recipe.outputs !== undefined) {
      if (!Array.isArray(recipe.outputs) || recipe.outputs.length === 0) {
        errors.push(`recipe ${recipe.ref.id} outputs must be a non-empty array when present`);
      } else {
        const seenOutputNames = new Set<string>();
        const boundOutputSteps = new Set<string>();
        for (const [idx, binding] of recipe.outputs.entries()) {
          if (typeof binding.name !== 'string' || binding.name.length === 0) {
            errors.push(`recipe ${recipe.ref.id} outputs[${idx}].name must be a non-empty string`);
            continue;
          }
          if (seenOutputNames.has(binding.name)) {
            errors.push(`recipe ${recipe.ref.id} declares duplicate output name "${binding.name}"`);
            continue;
          }
          seenOutputNames.add(binding.name);
          const sourceTool = toolByStepId.get(binding.fromStep);
          const sourcePort = sourceTool?.outputs.find((port) => port.name === binding.fromPort);
          if (!sourceTool || !sourcePort) {
            errors.push(`recipe ${recipe.ref.id} output ${binding.name} does not match a declared step output port (${binding.fromStep}.${binding.fromPort})`);
            continue;
          }
          boundOutputSteps.add(binding.fromStep);
        }
        if (recipe.composition === 'compatible') {
          const stepsWithOutgoing = new Set(recipe.edges.map((edge) => edge.fromStep));
          for (const step of recipe.steps) {
            if (!stepsWithOutgoing.has(step.id) && !boundOutputSteps.has(step.id)) {
              errors.push(`recipe ${recipe.ref.id} terminal sink step "${step.id}" is not bound in outputs`);
            }
          }
        }
      }
    }

    if (recipe.scientificValidation === 'provided-with-scope' && !recipe.validationScope) {
      errors.push(`recipe ${recipe.ref.id} scientific validation is missing its scope`);
    }
  }
}

async function checkFiles(
  assets: { path: string; asset: Record<string, unknown> }[],
  files: Map<string, Uint8Array>,
  errors: string[],
) {
  for (const entry of assets) {
    const assetPath = String(entry.asset.path);
    const bytes = files.get(assetPath);
    if (!bytes) {
      errors.push(`${entry.path} file ${assetPath} is missing`);
      continue;
    }
    if (bytes.byteLength !== entry.asset.bytes) errors.push(`${entry.path} size does not match ${assetPath}`);
    const hash = await sha256Hex(bytes);
    if (hash !== entry.asset.sha256) errors.push(`${entry.path} hash does not match ${assetPath}`);
  }
}

function checkFieldDefault(field: SchemaField, path: string, errors: string[]) {
  if (field.kind === 'enum' && !field.values.includes(field.default)) errors.push(`${path} default for ${field.name} is not in the enum`);
  if (field.kind === 'integer') {
    if (field.default === null) {
      if (!field.nullable) errors.push(`${path} default for ${field.name} is null without nullable`);
    } else if (!Number.isSafeInteger(field.default) || field.default < field.minimum || field.default > field.maximum) {
      errors.push(`${path} default for ${field.name} is outside its bounds`);
    }
  }
  if (field.kind === 'string') {
    if (field.default === null) {
      if (!field.nullable) errors.push(`${path} default for ${field.name} is null without nullable`);
    } else if (field.default.length < field.minLength || field.default.length > field.maxLength) {
      errors.push(`${path} default for ${field.name} is outside its length bounds`);
    }
  }
  if ((field.kind === 'integer' || field.kind === 'number') && field.minimum > field.maximum) {
    errors.push(`${path} ${field.name} minimum is greater than its maximum`);
  }
}

function checkPort(value: unknown, path: string, errors: string[]) {
  const port = record(value, path, errors);
  if (!port) return;
  allow(port, path, ['name', 'type', 'required', 'variadic', 'minItems', 'semanticContractRef'], errors);
  stringField(port, path, 'name', errors);
  readRef(port.type, `${path}.type`, errors);
  if (typeof port.required !== 'boolean') errors.push(`${path}.required must be a boolean`);
  if (port.variadic !== undefined && typeof port.variadic !== 'boolean') errors.push(`${path}.variadic must be a boolean`);
  if (port.minItems !== undefined && (typeof port.minItems !== 'number' || !Number.isInteger(port.minItems) || port.minItems < 0)) {
    errors.push(`${path}.minItems must be a non-negative integer`);
  }
  stringField(port, path, 'semanticContractRef', errors);
}

function checkAsset(value: unknown, path: string, errors: string[]): Record<string, unknown> | null {
  const asset = record(value, path, errors);
  if (!asset) return null;
  allow(asset, path, ['path', 'sha256', 'bytes', 'mediaType', 'redistribution', 'licenseRef'], errors);
  const pathProblem = typeof asset.path === 'string' ? assetPathProblem(asset.path) : 'must be a string';
  if (pathProblem) errors.push(`${path}.path ${pathProblem}`);
  digestField(asset.sha256, `${path}.sha256`, errors);
  if (typeof asset.bytes !== 'number' || !Number.isSafeInteger(asset.bytes) || asset.bytes < 0) errors.push(`${path}.bytes must be a non-negative integer`);
  stringField(asset, path, 'mediaType', errors);
  if (!['allowed', 'restricted', 'unknown'].includes(String(asset.redistribution))) errors.push(`${path}.redistribution is not allowed, restricted, or unknown`);
  if (asset.licenseRef !== undefined) stringField(asset, path, 'licenseRef', errors);
  return asset;
}

export function assetPathProblem(path: string): string | null {
  if (path.length === 0) return 'is empty';
  if (path.includes('\\') || path.includes('\0')) return 'contains illegal characters';
  if (/^[a-z][a-z0-9+.-]*:/i.test(path)) return 'uses a URL scheme';
  if (path.startsWith('/') || path.startsWith('./')) return 'must be catalog-relative without a leading slash';
  const parts = path.split('/');
  if (parts.some((part) => part === '' || part === '.' || part === '..')) return 'contains an empty, current, or parent segment';
  if (!/^[a-zA-Z0-9._/-]+$/.test(path)) return 'contains characters outside the catalog set';
  return null;
}

export function normalizeBasePath(baseUrl = '/'): string {
  const trimmed = baseUrl.trim().replace(/^\/+|\/+$/g, '');
  return trimmed.length === 0 ? '/' : `/${trimmed}/`;
}

export function routerBasename(baseUrl = import.meta.env.BASE_URL): string | undefined {
  const normalized = normalizeBasePath(baseUrl);
  return normalized === '/' ? undefined : normalized.slice(0, -1);
}

export function catalogUrl(relPath: string, baseUrl = import.meta.env.BASE_URL): string {
  const problem = assetPathProblem(relPath);
  if (problem) throw new Error(`Unsafe catalog path: ${problem}`);
  return `${normalizeBasePath(baseUrl)}catalog/${relPath.split('/').map(encodeURIComponent).join('/')}`;
}

export function catalogAssetUrl(path: string, baseUrl = import.meta.env.BASE_URL): string {
  return catalogUrl(path, baseUrl);
}

function indexIds(values: unknown[], path: string, claim: (id: string, path: string) => void, errors: string[]) {
  values.forEach((value, index) => {
    const row = record(value, `${path}[${index}]`, errors);
    if (row && typeof row.id === 'string') claim(row.id, `${path}[${index}]`);
  });
}

function byId<T extends { id: string }>(values: T[]): Map<string, T> {
  return new Map(values.map((value) => [value.id, value]));
}

function refKey(ref: { id: string; version: string }): string {
  return `${ref.id}@${ref.version}`;
}

function readRef(value: unknown, path: string, errors: string[]): { id: string; version: string } | null {
  const ref = record(value, path, errors);
  if (!ref) return null;
  allow(ref, path, ['id', 'version'], errors);
  if (typeof ref.id !== 'string' || !ID.test(ref.id)) errors.push(`${path}.id is not a catalog id`);
  if (typeof ref.version !== 'string' || !VERSION.test(ref.version)) errors.push(`${path}.version is not a catalog version`);
  if (typeof ref.id === 'string' && typeof ref.version === 'string') return { id: ref.id, version: ref.version };
  return null;
}

function digestField(value: unknown, path: string, errors: string[]) {
  if (typeof value !== 'string' || !isDigest(value)) errors.push(`${path} must be a lowercase SHA-256 hex digest`);
}

function stringField(row: Record<string, unknown>, path: string, key: string, errors: string[]) {
  if (typeof row[key] !== 'string' || row[key] === '') errors.push(`${path}.${key} must be a non-empty string`);
}

function stringList(value: unknown, path: string, errors: string[]) {
  if (!Array.isArray(value) || value.some((item) => typeof item !== 'string')) errors.push(`${path} must be a list of strings`);
}

function array(value: unknown, path: string, errors: string[]): unknown[] {
  if (!Array.isArray(value)) {
    errors.push(`${path} must be an array`);
    return [];
  }
  return value;
}

function record(value: unknown, path: string, errors: string[]): Record<string, unknown> | null {
  if (!isRecord(value)) {
    errors.push(`${path} must be an object`);
    return null;
  }
  return value;
}

function allow(row: Record<string, unknown>, path: string, allowed: string[], errors: string[]) {
  for (const key of Object.keys(row)) {
    if (!allowed.includes(key)) errors.push(`${path}.${key} is not a known field`);
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function benchmarkMetrics(value: unknown, path: string, errors: string[]) {
  const row = record(value, path, errors);
  if (!row) return;
  const numbers = ['inputBytes', 'inputRecords', 'medianNanoseconds', 'iqrNanoseconds', 'peakMemoryBytes', 'artifactBytes', 'runs'];
  allow(row, path, ['target', 'case', 'throughputBytesPerSecond', 'peakMemoryKind', ...numbers], errors);
  if (row.target !== 'native' && row.target !== 'wasm') errors.push(`${path}.target must be native or wasm`);
  if (row.peakMemoryKind !== 'rss' && row.peakMemoryKind !== 'wasm-linear-memory') {
    errors.push(`${path}.peakMemoryKind must be rss or wasm-linear-memory`);
  }
  stringField(row, path, 'case', errors);
  for (const key of numbers) nonNegative(row[key], `${path}.${key}`, errors);
  if (row.throughputBytesPerSecond !== undefined) nonNegative(row.throughputBytesPerSecond, `${path}.throughputBytesPerSecond`, errors);
}

function nonNegative(value: unknown, path: string, errors: string[]) {
  if (typeof value !== 'number' || !Number.isFinite(value) || value < 0) errors.push(`${path} must be a non-negative number`);
}
