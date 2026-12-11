import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { findTool } from '../catalog/model.ts';
import type { Catalog } from '../catalog/types.ts';
import { validateCatalog } from '../catalog/validate.ts';
import { resolveRecipePipeline } from '../workbench/recipeRunner.ts';
import {
  INPUT_NODE_HEIGHT,
  INPUT_NODE_WIDTH,
  STEP_NODE_WIDTH,
  addInputNode,
  addStepNode,
  autoLayout,
  connectEdge,
  createEmptyGraph,
  graphFromRecipe,
  makeInputEdgeId,
  makeStepEdgeId,
  parseRecipeJson,
  stepNodeHeight,
  toCanonicalRecipe,
  toCanonicalRecipeJson,
  toCliCommand,
  updateInputNode,
  updateStepConfig,
  validateComposerGraph,
} from './model.ts';

const shippedCatalogDir = fileURLToPath(new URL('../../public/catalog/', import.meta.url));

function loadShippedCatalog(): Catalog {
  const snapshot = JSON.parse(readFileSync(join(shippedCatalogDir, 'snapshot.json'), 'utf8'));
  const documents = JSON.parse(readFileSync(join(shippedCatalogDir, 'documents.json'), 'utf8'));
  return { snapshot, documents };
}

function boxesOverlap(
  a: { x: number; y: number; w: number; h: number },
  b: { x: number; y: number; w: number; h: number },
): boolean {
  return a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y;
}

describe('visual recipe composer model', () => {
  const catalog = loadShippedCatalog();

  it('flags an empty graph as incompatible and never claims scientific validation', () => {
    const empty = createEmptyGraph();
    const validation = validateComposerGraph(catalog, empty);
    expect(validation.composition).toBe('incompatible');
    expect(validation.scientificValidation).toBe('not-provided');
    expect(validation.browserRunnable).toBe(false);
    expect(validation.errors.some((e) => e.code === 'empty-graph')).toBe(true);
  });

  it('clones, auto-layouts, validates, exports, and round-trips all curated recipes', async () => {
    expect(catalog.documents.recipes.length).toBeGreaterThanOrEqual(8);

    for (const curated of catalog.documents.recipes) {
      const graph = graphFromRecipe(catalog, curated);
      const validation = validateComposerGraph(catalog, graph);

      expect(validation.errors, `${curated.ref.id} errors`).toEqual([]);
      expect(validation.composition).toBe('compatible');
      expect(validation.scientificValidation).toBe('not-provided');
      expect(validation.browserRunnable).toBe(true);

      // Verify expected topology for key curated recipes.
      if (curated.ref.id === 'moonwater.fastq-qc-bundle') {
        expect(validation.topology).toBe('fanout');
        expect(validation.usesExplicitInputs).toBe(false);
        expect(validation.sinkStepIds.length).toBe(3);
      } else if (
        curated.ref.id === 'moonwater.clinical-panel-vcf-qc'
        || curated.ref.id === 'moonwater.gff-exon-panel-vcf-stats'
      ) {
        expect(validation.topology).toBe('dag');
        expect(validation.usesExplicitInputs).toBe(true);
        expect(graph.inputs.length).toBe(2);
      } else if (curated.ref.id === 'moonwater.nanopore-methylation-probe-prep') {
        expect(validation.topology).toBe('dag');
        expect(validation.usesExplicitInputs).toBe(true);
        expect(graph.inputs.length).toBe(3);
        expect(validation.sinkStepIds).toEqual(['sample_probes']);
      } else if (curated.ref.id === 'moonwater.clinical-panel-bam-vcf-qc') {
        expect(validation.topology).toBe('dag');
        expect(validation.usesExplicitInputs).toBe(true);
        expect(graph.inputs.length).toBe(4);
        expect([...validation.sinkStepIds].sort()).toEqual(['panel_depth', 'variant_qc']);
      } else {
        expect(validation.topology).toBe('linear');
        expect(validation.usesExplicitInputs).toBe(false);
      }

      // Auto-layout must produce zero overlapping node boxes.
      const boxes = [
        ...graph.inputs.map((n) => ({ id: `in:${n.id}`, x: n.x, y: n.y, w: INPUT_NODE_WIDTH, h: INPUT_NODE_HEIGHT })),
        ...graph.steps.map((s) => ({
          id: `step:${s.id}`,
          x: s.x,
          y: s.y,
          w: STEP_NODE_WIDTH,
          h: stepNodeHeight(findTool(catalog, s.toolRef.id, s.toolRef.version)),
        })),
      ];
      for (let i = 0; i < boxes.length; i += 1) {
        for (let j = i + 1; j < boxes.length; j += 1) {
          expect(
            boxesOverlap(boxes[i], boxes[j]),
            `${curated.ref.id}: ${boxes[i].id} overlaps ${boxes[j].id}`,
          ).toBe(false);
        }
      }

      // Exported canonical JSON must pass `resolveRecipePipeline` AND `validateCatalog`.
      const exported = toCanonicalRecipe(catalog, graph, validation);
      expect(exported.scientificValidation).toBe('not-provided');
      expect(exported.composition).toBe('compatible');

      const plan = resolveRecipePipeline(catalog, exported);
      expect(plan.ok, `${curated.ref.id} plan`).toBe(true);

      const candidateDocs = {
        ...catalog.documents,
        recipes: [exported],
      };
      const catalogCheck = await validateCatalog(catalog.snapshot, candidateDocs);
      expect(catalogCheck.ok ? [] : catalogCheck.errors, `${curated.ref.id} validateCatalog`).toEqual([]);

      // Round-trip through JSON import.
      const jsonText = toCanonicalRecipeJson(catalog, graph, validation);
      const parsed = parseRecipeJson(catalog, jsonText);
      expect(parsed.ok, `${curated.ref.id} round-trip`).toBe(true);
      if (parsed.ok) {
        const roundTripValidation = validateComposerGraph(catalog, parsed.graph);
        expect(roundTripValidation.composition).toBe('compatible');
        expect(roundTripValidation.errors).toEqual([]);
      }
    }
  });

  it('builds a custom 2-step linear FASTA pipeline and generates exact single-input CLI command', async () => {
    const filterTool = findTool(catalog, 'moonwater.seq-filter', '0.1.0')!;
    const statsTool = findTool(catalog, 'moonwater.seq-stats', '0.1.0')!;

    let graph = createEmptyGraph({
      id: 'moonwater.custom-fasta-qc',
      version: '0.1.0',
      name: 'Custom FASTA QC',
    });
    const inp = addInputNode(graph, { id: 'sequences', formats: ['fasta'] });
    graph = inp.graph;
    const s1 = addStepNode(graph, filterTool, 'filter');
    graph = s1.graph;
    const s2 = addStepNode(graph, statsTool, 'stats');
    graph = s2.graph;

    graph = connectEdge(graph, {
      id: makeInputEdgeId(inp.node.id, 'filter', 'sequences'),
      kind: 'input',
      fromInputId: inp.node.id,
      toStepId: 'filter',
      toPort: 'sequences',
    });
    graph = connectEdge(graph, {
      id: makeStepEdgeId('filter', 'filtered', 'stats', 'sequences'),
      kind: 'step',
      fromStepId: 'filter',
      fromPort: 'filtered',
      toStepId: 'stats',
      toPort: 'sequences',
    });
    graph = autoLayout(graph, catalog);

    const validation = validateComposerGraph(catalog, graph);
    expect(validation.errors).toEqual([]);
    expect(validation.composition).toBe('compatible');
    expect(validation.topology).toBe('linear');
    expect(validation.usesExplicitInputs).toBe(false);

    const recipe = toCanonicalRecipe(catalog, graph, validation);
    expect(recipe.inputs).toBeUndefined();
    expect(recipe.scientificValidation).toBe('not-provided');
    expect(resolveRecipePipeline(catalog, recipe).ok).toBe(true);

    const catalogCheck = await validateCatalog(catalog.snapshot, {
      ...catalog.documents,
      recipes: [recipe],
    });
    expect(catalogCheck.ok ? [] : catalogCheck.errors).toEqual([]);

    const cli = toCliCommand(recipe, graph);
    expect(cli).toContain('moonwater run-recipe custom-fasta-qc.json');
    expect(cli).toContain('--input sequences.fasta');
    expect(cli).toContain('--receipt receipt.json');
  });

  it('generates multi-port --input-port CLI flags for ADR-0011 DAG recipes', () => {
    const clinical = catalog.documents.recipes.find((r) => r.ref.id === 'moonwater.clinical-panel-vcf-qc')!;
    const graph = graphFromRecipe(catalog, clinical);
    const validation = validateComposerGraph(catalog, graph);
    const recipe = toCanonicalRecipe(catalog, graph, validation);
    const cli = toCliCommand(recipe, graph);

    expect(cli).toContain('moonwater run-recipe clinical-panel-vcf-qc.json');
    expect(cli).toContain('--input-port variants=variants.vcf');
    expect(cli).toContain('--input-port panel=regions.bed');
    expect(cli).toContain('--receipt receipt.json');
  });

  it('detects cycles via Kahn topological sort and rejects self-loops', () => {
    const filterTool = findTool(catalog, 'moonwater.seq-filter', '0.1.0')!;
    const revcompTool = findTool(catalog, 'moonwater.seq-revcomp', '0.1.0')!;

    let graph = createEmptyGraph();
    const s1 = addStepNode(graph, filterTool, 'step_a');
    graph = s1.graph;
    const s2 = addStepNode(graph, revcompTool, 'step_b');
    graph = s2.graph;

    graph = connectEdge(graph, {
      id: makeStepEdgeId('step_a', 'filtered', 'step_b', 'sequences'),
      kind: 'step',
      fromStepId: 'step_a',
      fromPort: 'filtered',
      toStepId: 'step_b',
      toPort: 'sequences',
    });
    graph = connectEdge(graph, {
      id: makeStepEdgeId('step_b', 'revcomp', 'step_a', 'sequences'),
      kind: 'step',
      fromStepId: 'step_b',
      fromPort: 'revcomp',
      toStepId: 'step_a',
      toPort: 'sequences',
    });

    const validation = validateComposerGraph(catalog, graph);
    expect(validation.composition).toBe('incompatible');
    expect(validation.errors.some((e) => e.code === 'cycle')).toBe(true);

    // Self-loop check
    let selfLoopGraph = createEmptyGraph();
    const sSelf = addStepNode(selfLoopGraph, filterTool, 'loop');
    selfLoopGraph = sSelf.graph;
    selfLoopGraph = connectEdge(selfLoopGraph, {
      id: makeStepEdgeId('loop', 'filtered', 'loop', 'sequences'),
      kind: 'step',
      fromStepId: 'loop',
      fromPort: 'filtered',
      toStepId: 'loop',
      toPort: 'sequences',
    });
    const selfVal = validateComposerGraph(catalog, selfLoopGraph);
    expect(selfVal.composition).toBe('incompatible');
    expect(selfVal.errors.some((e) => e.code === 'self-loop')).toBe(true);
  });

  it('detects format mismatches across input->step, step->step, ADR-0009 FASTQ refinement, and gzip-decompress', () => {
    // 1. Wiring FASTA input into BED (`clinical-panel-vcf-qc` panel port)
    const clinical = catalog.documents.recipes.find((r) => r.ref.id === 'moonwater.clinical-panel-vcf-qc')!;
    let graph = graphFromRecipe(catalog, clinical);
    graph = updateInputNode(graph, 'panel', { formats: ['fasta'] });
    const badInputVal = validateComposerGraph(catalog, graph);
    expect(badInputVal.composition).toBe('incompatible');
    expect(badInputVal.errors.some((e) => e.code === 'format-mismatch')).toBe(true);

    // 2. Wiring BED output into VCF input
    const bedMerge = findTool(catalog, 'moonwater.bed-merge', '0.1.0')!;
    const vcfStats = findTool(catalog, 'moonwater.vcf-stats', '0.1.0')!;
    let crossDomain = createEmptyGraph();
    const bedIn = addInputNode(crossDomain, { id: 'bed', formats: ['bed3'] });
    crossDomain = bedIn.graph;
    crossDomain = addStepNode(crossDomain, bedMerge, 'merge').graph;
    crossDomain = addStepNode(crossDomain, vcfStats, 'vcf').graph;
    crossDomain = connectEdge(crossDomain, {
      id: makeInputEdgeId('bed', 'merge', 'intervals'),
      kind: 'input',
      fromInputId: 'bed',
      toStepId: 'merge',
      toPort: 'intervals',
    });
    const badEdgeId = makeStepEdgeId('merge', 'merged', 'vcf', 'variants');
    crossDomain = connectEdge(crossDomain, {
      id: badEdgeId,
      kind: 'step',
      fromStepId: 'merge',
      fromPort: 'merged',
      toStepId: 'vcf',
      toPort: 'variants',
    });
    const crossVal = validateComposerGraph(catalog, crossDomain);
    expect(crossVal.composition).toBe('incompatible');
    expect(crossVal.edgeStatusById[badEdgeId]?.compatible).toBe(false);
    expect(crossVal.errors.some((e) => e.code === 'format-mismatch')).toBe(true);

    // 3. ADR-0009 FASTQ refinement: seq-filter(fasta) -> seq-qual fails; seq-filter(fastq) -> seq-qual passes
    const seqFilter = findTool(catalog, 'moonwater.seq-filter', '0.1.0')!;
    const seqQual = findTool(catalog, 'moonwater.seq-qual', '0.1.0')!;
    let refineGraph = createEmptyGraph();
    refineGraph = addInputNode(refineGraph, { id: 'reads', formats: ['fastq'] }).graph;
    refineGraph = addStepNode(refineGraph, seqFilter, 'filter').graph;
    refineGraph = addStepNode(refineGraph, seqQual, 'qual').graph;
    refineGraph = connectEdge(refineGraph, {
      id: makeInputEdgeId('reads', 'filter', 'sequences'),
      kind: 'input',
      fromInputId: 'reads',
      toStepId: 'filter',
      toPort: 'sequences',
    });
    refineGraph = connectEdge(refineGraph, {
      id: makeStepEdgeId('filter', 'filtered', 'qual', 'reads'),
      kind: 'step',
      fromStepId: 'filter',
      fromPort: 'filtered',
      toStepId: 'qual',
      toPort: 'reads',
    });

    // Default seq-filter format is 'fasta', so wiring to seq-qual must fail
    const refineFail = validateComposerGraph(catalog, refineGraph);
    expect(refineFail.composition).toBe('incompatible');
    expect(refineFail.errors.some((e) => e.code === 'format-mismatch')).toBe(true);

    // Switching seq-filter config.format to 'fastq' satisfies ADR-0009 refinement
    refineGraph = updateStepConfig(refineGraph, 'filter', {
      ...seqFilter.resolvedDefaults,
      format: 'fastq',
    });
    const refinePass = validateComposerGraph(catalog, refineGraph);
    expect(refinePass.errors).toEqual([]);
    expect(refinePass.composition).toBe('compatible');

    // 4. gzip-decompress wired directly into typed seq-stats surfaces explicit guidance
    const gzipTool = findTool(catalog, 'moonwater.gzip-decompress', '0.1.0')!;
    const seqStats = findTool(catalog, 'moonwater.seq-stats', '0.1.0')!;
    let gzipGraph = createEmptyGraph();
    gzipGraph = addInputNode(gzipGraph, { id: 'gz', formats: ['gzip'] }).graph;
    gzipGraph = addStepNode(gzipGraph, gzipTool, 'unzip').graph;
    gzipGraph = addStepNode(gzipGraph, seqStats, 'stats').graph;
    gzipGraph = connectEdge(gzipGraph, {
      id: makeInputEdgeId('gz', 'unzip', 'compressed'),
      kind: 'input',
      fromInputId: 'gz',
      toStepId: 'unzip',
      toPort: 'compressed',
    });
    const gzipEdgeId = makeStepEdgeId('unzip', 'decompressed', 'stats', 'sequences');
    gzipGraph = connectEdge(gzipGraph, {
      id: gzipEdgeId,
      kind: 'step',
      fromStepId: 'unzip',
      fromPort: 'decompressed',
      toStepId: 'stats',
      toPort: 'sequences',
    });
    const gzipVal = validateComposerGraph(catalog, gzipGraph);
    expect(gzipVal.composition).toBe('incompatible');
    expect(gzipVal.edgeStatusById[gzipEdgeId]?.reason).toContain('--decompress gzip');
  });

  it('detects missing required ports, duplicate incoming wires, external fan-out, and raw-bytes multi-sink', () => {
    const intersectTool = findTool(catalog, 'moonwater.vcf-bed-intersect', '0.1.0')!;
    let missingPortGraph = createEmptyGraph();
    missingPortGraph = addInputNode(missingPortGraph, { id: 'variants', formats: ['vcf4'] }).graph;
    missingPortGraph = addStepNode(missingPortGraph, intersectTool, 'intersect').graph;
    missingPortGraph = connectEdge(missingPortGraph, {
      id: makeInputEdgeId('variants', 'intersect', 'variants'),
      kind: 'input',
      fromInputId: 'variants',
      toStepId: 'intersect',
      toPort: 'variants',
    });
    const missingVal = validateComposerGraph(catalog, missingPortGraph);
    expect(missingVal.composition).toBe('incompatible');
    expect(missingVal.errors.some((e) => e.code === 'missing-required-port' && e.message.includes('regions'))).toBe(true);

    // Duplicate wire on same (step, port)
    let dupGraph = addInputNode(missingPortGraph, { id: 'variants_2', formats: ['vcf4'] }).graph;
    dupGraph = connectEdge(dupGraph, {
      id: makeInputEdgeId('variants_2', 'intersect', 'variants'),
      kind: 'input',
      fromInputId: 'variants_2',
      toStepId: 'intersect',
      toPort: 'variants',
    });
    const dupVal = validateComposerGraph(catalog, dupGraph);
    expect(dupVal.errors.some((e) => e.code === 'duplicate-binding')).toBe(true);

    // Multi-sink raw-bytes rejection (ADR-0009)
    const seqFilter = findTool(catalog, 'moonwater.seq-filter', '0.1.0')!;
    const seqRevcomp = findTool(catalog, 'moonwater.seq-revcomp', '0.1.0')!;
    let rawSinkGraph = createEmptyGraph();
    rawSinkGraph = addInputNode(rawSinkGraph, { id: 'input', formats: ['fasta'] }).graph;
    rawSinkGraph = addStepNode(rawSinkGraph, seqFilter, 'filter').graph;
    rawSinkGraph = addStepNode(rawSinkGraph, seqRevcomp, 'rc1').graph;
    rawSinkGraph = addStepNode(rawSinkGraph, seqRevcomp, 'rc2').graph;
    rawSinkGraph = connectEdge(rawSinkGraph, {
      id: makeInputEdgeId('input', 'filter', 'sequences'),
      kind: 'input',
      fromInputId: 'input',
      toStepId: 'filter',
      toPort: 'sequences',
    });
    rawSinkGraph = connectEdge(rawSinkGraph, {
      id: makeStepEdgeId('filter', 'filtered', 'rc1', 'sequences'),
      kind: 'step',
      fromStepId: 'filter',
      fromPort: 'filtered',
      toStepId: 'rc1',
      toPort: 'sequences',
    });
    rawSinkGraph = connectEdge(rawSinkGraph, {
      id: makeStepEdgeId('filter', 'filtered', 'rc2', 'sequences'),
      kind: 'step',
      fromStepId: 'filter',
      fromPort: 'filtered',
      toStepId: 'rc2',
      toPort: 'sequences',
    });
    const rawSinkVal = validateComposerGraph(catalog, rawSinkGraph);
    expect(rawSinkVal.composition).toBe('incompatible');
    expect(rawSinkVal.errors.some((e) => e.code === 'multi-sink-raw-bytes')).toBe(true);
  });

  it('validates step config JSON syntax and schema constraints', () => {
    const filterTool = findTool(catalog, 'moonwater.seq-filter', '0.1.0')!;
    let graph = createEmptyGraph();
    graph = addInputNode(graph, { id: 'input', formats: ['fasta'] }).graph;
    graph = addStepNode(graph, filterTool, 'filter').graph;
    graph = connectEdge(graph, {
      id: makeInputEdgeId('input', 'filter', 'sequences'),
      kind: 'input',
      fromInputId: 'input',
      toStepId: 'filter',
      toPort: 'sequences',
    });

    const badJsonGraph = updateStepConfig(graph, 'filter', filterTool.resolvedDefaults, '{bad json');
    const badJsonVal = validateComposerGraph(catalog, badJsonGraph);
    expect(badJsonVal.composition).toBe('incompatible');
    expect(badJsonVal.errors.some((e) => e.code === 'invalid-config-json')).toBe(true);

    const badSchemaGraph = updateStepConfig(graph, 'filter', {
      ...filterTool.resolvedDefaults,
      format: 'not-a-format',
    });
    const badSchemaVal = validateComposerGraph(catalog, badSchemaGraph);
    expect(badSchemaVal.composition).toBe('incompatible');
    expect(badSchemaVal.errors.some((e) => e.code === 'invalid-config-schema')).toBe(true);
  });

  it('rejects malformed or unknown-tool JSON on import gracefully', () => {
    const malformed = parseRecipeJson(catalog, '{not json');
    expect(malformed.ok).toBe(false);

    const missingTool = parseRecipeJson(
      catalog,
      JSON.stringify({
        ref: { id: 'moonwater.test', version: '0.1.0' },
        steps: [{ id: 's1', tool: { id: 'moonwater.does-not-exist', version: '9.9.9' }, config: {} }],
        edges: [],
      }),
    );
    expect(missingTool.ok).toBe(false);
    if (!missingTool.ok) expect(missingTool.error).toContain('moonwater.does-not-exist@9.9.9');
  });

  it('imports, auto-layouts, validates, and generates CLI commands for both v0.6.0 showcase multi-port DAG recipes', async () => {
    const repoRecipesDir = fileURLToPath(new URL('../../../recipes/', import.meta.url));
    const cases = [
      {
        file: 'nanopore-methylation-probe-prep.json',
        id: 'moonwater.nanopore-methylation-probe-prep',
        expectedInputs: ['alignments', 'probes', 'genome'],
        expectedSteps: 4,
        expectedSinks: ['sample_probes'],
        expectedCliFlags: [
          '--input-port alignments=alignments.bam',
          '--input-port probes=regions.bed',
          '--input-port genome=genome.chrom.sizes',
        ],
      },
      {
        file: 'clinical-panel-bam-vcf-qc.json',
        id: 'moonwater.clinical-panel-bam-vcf-qc',
        expectedInputs: ['alignments', 'panel', 'variants', 'reference'],
        expectedSteps: 6,
        expectedSinks: ['panel_depth', 'variant_qc'],
        expectedCliFlags: [
          '--input-port alignments=alignments.bam',
          '--input-port panel=regions.bed',
          '--input-port variants=variants.vcf',
          '--input-port reference=sequences.fasta',
        ],
      },
    ] as const;

    for (const item of cases) {
      const raw = readFileSync(join(repoRecipesDir, item.file), 'utf8');
      const parsed = parseRecipeJson(catalog, raw);
      expect(parsed.ok, `${item.file} parse`).toBe(true);
      if (!parsed.ok) continue;

      const graph = parsed.graph;
      expect(graph.meta.id).toBe(item.id);
      expect(graph.inputs.map((n) => n.id)).toEqual([...item.expectedInputs]);
      expect(graph.steps.length).toBe(item.expectedSteps);

      const validation = validateComposerGraph(catalog, graph);
      expect(validation.errors, `${item.file} errors`).toEqual([]);
      expect(validation.composition).toBe('compatible');
      expect(validation.scientificValidation).toBe('not-provided');
      expect(validation.topology).toBe('dag');
      expect(validation.usesExplicitInputs).toBe(true);
      expect(validation.browserRunnable).toBe(true);
      expect([...validation.sinkStepIds].sort()).toEqual([...item.expectedSinks]);

      // Auto-layout must produce zero overlapping node boxes.
      const boxes = [
        ...graph.inputs.map((n) => ({ id: `in:${n.id}`, x: n.x, y: n.y, w: INPUT_NODE_WIDTH, h: INPUT_NODE_HEIGHT })),
        ...graph.steps.map((s) => ({
          id: `step:${s.id}`,
          x: s.x,
          y: s.y,
          w: STEP_NODE_WIDTH,
          h: stepNodeHeight(findTool(catalog, s.toolRef.id, s.toolRef.version)),
        })),
      ];
      for (let i = 0; i < boxes.length; i += 1) {
        for (let j = i + 1; j < boxes.length; j += 1) {
          expect(
            boxesOverlap(boxes[i], boxes[j]),
            `${item.file}: ${boxes[i].id} overlaps ${boxes[j].id}`,
          ).toBe(false);
        }
      }

      const exported = toCanonicalRecipe(catalog, graph, validation);
      expect(resolveRecipePipeline(catalog, exported).ok, `${item.file} plan`).toBe(true);

      const catalogCheck = await validateCatalog(catalog.snapshot, {
        ...catalog.documents,
        recipes: [exported],
      });
      expect(catalogCheck.ok ? [] : catalogCheck.errors, `${item.file} validateCatalog`).toEqual([]);

      const cli = toCliCommand(exported, graph);
      for (const flag of item.expectedCliFlags) {
        expect(cli).toContain(flag);
      }
      expect(cli).toContain('--receipt receipt.json');
    }
  });
});
