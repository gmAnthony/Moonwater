import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { findTool } from '../catalog/model.ts';
import type { Catalog } from '../catalog/types.ts';
import { validateCatalog } from '../catalog/validate.ts';
import { resolveRecipePipeline } from '../workbench/recipeRunner.ts';
import { effectiveSemanticContract, portFormatBadge } from './formats.ts';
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
      } else if (curated.ref.id === 'moonwater.nanopore-multimodal-bam-prep') {
        expect(validation.topology).toBe('dag');
        expect(validation.usesExplicitInputs).toBe(true);
        expect(graph.inputs.length).toBe(4);
        expect([...validation.sinkStepIds].sort()).toEqual(['allele_counts', 'bam_qc', 'binned_depth']);
      } else if (curated.ref.id === 'moonwater.harmonized-window-gc-profile') {
        expect(validation.topology).toBe('dag');
        expect(validation.usesExplicitInputs).toBe(true);
        expect(graph.inputs.length).toBe(4);
        expect(validation.sinkStepIds).toEqual(['window_gc']);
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

  it('imports, auto-layouts, validates, and generates CLI commands for both v0.7.0 showcase multi-port DAG recipes', async () => {
    const repoRecipesDir = fileURLToPath(new URL('../../../recipes/', import.meta.url));
    const cases = [
      {
        file: 'nanopore-multimodal-bam-prep.json',
        id: 'moonwater.nanopore-multimodal-bam-prep',
        expectedInputs: ['alignments', 'genome', 'repeats', 'sites'],
        expectedSteps: 5,
        expectedSinks: ['allele_counts', 'bam_qc', 'binned_depth'],
        expectedCliFlags: [
          '--input-port alignments=alignments.bam',
          '--input-port genome=genome.chrom.sizes',
          '--input-port repeats=regions.bed',
          '--input-port sites=variants.vcf',
        ],
      },
      {
        file: 'harmonized-window-gc-profile.json',
        id: 'moonwater.harmonized-window-gc-profile',
        expectedInputs: ['genome', 'aliases', 'repeats', 'reference'],
        expectedSteps: 4,
        expectedSinks: ['window_gc'],
        expectedCliFlags: [
          '--input-port genome=genome.chrom.sizes',
          '--input-port aliases=aliases.tsv',
          '--input-port repeats=regions.bed',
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
      const plan = resolveRecipePipeline(catalog, exported);
      expect(plan.ok, `${item.file} plan`).toBe(true);
      if (plan.ok) {
        expect(plan.recipeInputs.map((i) => i.name)).toEqual([...item.expectedInputs]);
      }

      const catalogCheck = await validateCatalog(catalog.snapshot, {
        ...catalog.documents,
        recipes: [exported],
      });
      expect(catalogCheck.ok ? [] : catalogCheck.errors, `${item.file} validateCatalog`).toEqual([]);

      const cli = toCliCommand(exported, graph);
      for (const flag of item.expectedCliFlags) {
        expect(cli).toContain(flag);
      }
      // Verify fanned-out `alignments` flag is emitted exactly once in CLI command.
      if (item.file === 'nanopore-multimodal-bam-prep.json') {
        expect(cli.match(/--input-port alignments=/g)?.length).toBe(1);
      }
      expect(cli).toContain('--receipt receipt.json');
    }
  });

  it('resolves Decision 4A format-driven semantic port typing for moonwater.chrom-rename across Composer, recipeRunner, and validateCatalog', async () => {
    const manifestPath = fileURLToPath(
      new URL('../../../crates/chrom-rename/moonwater-tool.json', import.meta.url),
    );
    const manifest = JSON.parse(readFileSync(manifestPath, 'utf8'));

    const existing = findTool(catalog, 'moonwater.chrom-rename', '0.1.0');
    const augCatalog: Catalog = existing
      ? catalog
      : {
          snapshot: {
            ...catalog.snapshot,
            tools: [
              ...catalog.snapshot.tools,
              {
                ...manifest.tool,
                sourceFiles: [],
                exampleIds: [],
                evidenceIds: [],
                benchmarkIds: [],
                artifactIds: ['art-chrom-rename-wasm'],
              },
            ],
            artifacts: [
              ...catalog.snapshot.artifacts,
              {
                id: 'art-chrom-rename-wasm',
                subject: manifest.tool.ref,
                target: 'wasm32-browser',
                interface: 'moonwater-abi-v2',
                demoAdapterId: 'moonwater-abi-v2',
                buildManifestRef: 'manifest.chrom-rename-wasm.0.1.0',
                asset: {
                  path: 'assets/moonwater.chrom-rename/0.1.0/moonwater_chrom_rename_wasm.wasm',
                  sha256: '0'.repeat(64),
                  bytes: 1024,
                  mediaType: 'application/wasm',
                  redistribution: 'allowed',
                  licenseRef: 'license.moonwater-core',
                },
              },
            ],
          },
          documents: {
            ...catalog.documents,
            toolIndex: [
              ...catalog.documents.toolIndex,
              { id: 'moonwater.chrom-rename', defaultVersion: '0.1.0' },
            ],
            documentation: [...catalog.documents.documentation, manifest.documentation],
            configSchemas: [...catalog.documents.configSchemas, manifest.configSchema],
            semanticContracts: [...catalog.documents.semanticContracts, ...manifest.semanticContracts],
            manifests: [
              ...catalog.documents.manifests,
              {
                id: 'manifest.chrom-rename-wasm.0.1.0',
                summary: 'Synthetic test manifest for Decision 4A composer validation.',
              },
            ],
            scientificValidation: [
              ...catalog.documents.scientificValidation,
              { subject: manifest.tool.ref, state: 'not-provided' },
            ],
          },
        };

    const chromRename = findTool(augCatalog, 'moonwater.chrom-rename', '0.1.0')!;
    const bedMap = findTool(augCatalog, 'moonwater.bed-map', '0.1.0')!;
    const vcfFilter = findTool(augCatalog, 'moonwater.vcf-filter', '0.1.0')!;
    const gffToBed = findTool(augCatalog, 'moonwater.gff-to-bed', '0.1.0')!;
    const bedComplement = findTool(augCatalog, 'moonwater.bed-complement', '0.1.0')!;
    const bedMerge = findTool(augCatalog, 'moonwater.bed-merge', '0.1.0')!;

    // 1. Live port badges & effective semantic contracts across all 4 formats + aliases.
    const inputPort = chromRename.inputs.find((p) => p.name === 'input')!;
    const aliasesPort = chromRename.inputs.find((p) => p.name === 'aliases')!;
    const renamedPort = chromRename.outputs.find((p) => p.name === 'renamed')!;

    expect(portFormatBadge(aliasesPort)).toBe('Alias Map');
    expect(effectiveSemanticContract(inputPort, { format: 'bed' })).toBe('semantic.intervals.plain-text-bed3');
    expect(effectiveSemanticContract(renamedPort, { format: 'bed' })).toBe('semantic.intervals.plain-text-bed3');
    expect(portFormatBadge(renamedPort, { format: 'bed' })).toBe('BED3+');

    expect(effectiveSemanticContract(renamedPort, { format: 'vcf' })).toBe('semantic.variants.plain-text-vcf4');
    expect(portFormatBadge(renamedPort, { format: 'vcf' })).toBe('VCF4');

    expect(effectiveSemanticContract(renamedPort, { format: 'gff' })).toBe('semantic.annotations.gff3-or-gtf');
    expect(portFormatBadge(renamedPort, { format: 'gff' })).toBe('GFF3/GTF');

    expect(effectiveSemanticContract(renamedPort, { format: 'chrom_sizes' })).toBe('semantic.genomics.chrom-sizes');
    expect(portFormatBadge(renamedPort, { format: 'chrom_sizes' })).toBe('chrom.sizes');

    // 2. Compatible DAG: chrom-rename(format="bed") -> bed-map.targets
    let bedDag = createEmptyGraph({
      id: 'moonwater.chrom-rename-bed-map',
      version: '0.1.0',
      name: 'Rename BED + Map Values',
    });
    bedDag = addInputNode(bedDag, { id: 'raw_targets', formats: ['bed3'] }).graph;
    bedDag = addInputNode(bedDag, { id: 'aliases', formats: ['chrom-alias-map'] }).graph;
    bedDag = addInputNode(bedDag, { id: 'values', formats: ['bed3'] }).graph;
    bedDag = addStepNode(bedDag, chromRename, 'rename_targets').graph;
    bedDag = addStepNode(bedDag, bedMap, 'map_vals').graph;
    bedDag = connectEdge(bedDag, {
      id: makeInputEdgeId('raw_targets', 'rename_targets', 'input'),
      kind: 'input',
      fromInputId: 'raw_targets',
      toStepId: 'rename_targets',
      toPort: 'input',
    });
    bedDag = connectEdge(bedDag, {
      id: makeInputEdgeId('aliases', 'rename_targets', 'aliases'),
      kind: 'input',
      fromInputId: 'aliases',
      toStepId: 'rename_targets',
      toPort: 'aliases',
    });
    bedDag = connectEdge(bedDag, {
      id: makeInputEdgeId('values', 'map_vals', 'values'),
      kind: 'input',
      fromInputId: 'values',
      toStepId: 'map_vals',
      toPort: 'values',
    });
    const renameToMapEdge = makeStepEdgeId('rename_targets', 'renamed', 'map_vals', 'targets');
    bedDag = connectEdge(bedDag, {
      id: renameToMapEdge,
      kind: 'step',
      fromStepId: 'rename_targets',
      fromPort: 'renamed',
      toStepId: 'map_vals',
      toPort: 'targets',
    });

    const bedVal = validateComposerGraph(augCatalog, bedDag);
    expect(bedVal.errors).toEqual([]);
    expect(bedVal.composition).toBe('compatible');
    expect(bedVal.browserRunnable).toBe(true);
    expect(bedVal.edgeStatusById[renameToMapEdge]?.compatible).toBe(true);

    const exportedBedRecipe = toCanonicalRecipe(augCatalog, bedDag, bedVal);
    expect(resolveRecipePipeline(augCatalog, exportedBedRecipe).ok).toBe(true);
    const catCheck = await validateCatalog(augCatalog.snapshot, {
      ...augCatalog.documents,
      recipes: [exportedBedRecipe],
    });
    expect(catCheck.ok ? [] : catCheck.errors).toEqual([]);
    expect(toCliCommand(exportedBedRecipe, bedDag)).toContain('--input-port aliases=aliases.tsv');

    // 3. Switching chrom-rename format to "vcf" breaks edge into bed-map (fails closed!)
    const mismatchedDag = updateStepConfig(bedDag, 'rename_targets', {
      format: 'vcf',
      unmappedPolicy: 'reject',
    });
    const mismatchVal = validateComposerGraph(augCatalog, mismatchedDag);
    expect(mismatchVal.composition).toBe('incompatible');
    expect(mismatchVal.edgeStatusById[renameToMapEdge]?.compatible).toBe(false);
    expect(mismatchVal.errors.some((e) => e.code === 'format-mismatch')).toBe(true);

    // 4. Compatible VCF, GFF, chrom_sizes outgoing edges + incoming BED edge into chrom-rename.input.
    const validPairs: Array<{
      format: string;
      inputFmt: 'vcf4' | 'gff3-gtf' | 'chrom-sizes';
      downstream: typeof vcfFilter;
      toPort: string;
      extraInput?: { port: string; fmt: 'bed3' };
    }> = [
      { format: 'vcf', inputFmt: 'vcf4', downstream: vcfFilter, toPort: 'variants' },
      { format: 'gff', inputFmt: 'gff3-gtf', downstream: gffToBed, toPort: 'annotations' },
      {
        format: 'chrom_sizes',
        inputFmt: 'chrom-sizes',
        downstream: bedComplement,
        toPort: 'genome',
        extraInput: { port: 'intervals', fmt: 'bed3' },
      },
    ];

    for (const pair of validPairs) {
      let g = createEmptyGraph({ id: `moonwater.test-rename-${pair.format.replace('_', '-')}`, version: '0.1.0', name: 'Test' });
      g = addInputNode(g, { id: 'src', formats: [pair.inputFmt] }).graph;
      g = addInputNode(g, { id: 'aliases', formats: ['chrom-alias-map'] }).graph;
      g = addStepNode(g, chromRename, 'rename').graph;
      g = updateStepConfig(g, 'rename', { format: pair.format, unmappedPolicy: 'reject' });
      g = addStepNode(g, pair.downstream, 'down').graph;
      g = connectEdge(g, {
        id: makeInputEdgeId('src', 'rename', 'input'),
        kind: 'input',
        fromInputId: 'src',
        toStepId: 'rename',
        toPort: 'input',
      });
      g = connectEdge(g, {
        id: makeInputEdgeId('aliases', 'rename', 'aliases'),
        kind: 'input',
        fromInputId: 'aliases',
        toStepId: 'rename',
        toPort: 'aliases',
      });
      if (pair.extraInput) {
        g = addInputNode(g, { id: 'extra', formats: [pair.extraInput.fmt] }).graph;
        g = connectEdge(g, {
          id: makeInputEdgeId('extra', 'down', pair.extraInput.port),
          kind: 'input',
          fromInputId: 'extra',
          toStepId: 'down',
          toPort: pair.extraInput.port,
        });
      }
      g = connectEdge(g, {
        id: makeStepEdgeId('rename', 'renamed', 'down', pair.toPort),
        kind: 'step',
        fromStepId: 'rename',
        fromPort: 'renamed',
        toStepId: 'down',
        toPort: pair.toPort,
      });

      const v = validateComposerGraph(augCatalog, g);
      expect(v.errors, `format=${pair.format}`).toEqual([]);
      expect(v.composition).toBe('compatible');
      const rec = toCanonicalRecipe(augCatalog, g, v);
      expect(resolveRecipePipeline(augCatalog, rec).ok, `plan format=${pair.format}`).toBe(true);
    }

    // 5. Upstream BED step -> chrom-rename(format="bed").input passes; format="vcf" fails.
    let incomingG = createEmptyGraph({ id: 'moonwater.merge-then-rename', version: '0.1.0', name: 'Merge Rename' });
    incomingG = addInputNode(incomingG, { id: 'bed', formats: ['bed3'] }).graph;
    incomingG = addInputNode(incomingG, { id: 'aliases', formats: ['chrom-alias-map'] }).graph;
    incomingG = addStepNode(incomingG, bedMerge, 'merge').graph;
    incomingG = addStepNode(incomingG, chromRename, 'rename').graph;
    incomingG = connectEdge(incomingG, {
      id: makeInputEdgeId('bed', 'merge', 'intervals'),
      kind: 'input',
      fromInputId: 'bed',
      toStepId: 'merge',
      toPort: 'intervals',
    });
    incomingG = connectEdge(incomingG, {
      id: makeInputEdgeId('aliases', 'rename', 'aliases'),
      kind: 'input',
      fromInputId: 'aliases',
      toStepId: 'rename',
      toPort: 'aliases',
    });
    const inEdgeId = makeStepEdgeId('merge', 'merged', 'rename', 'input');
    incomingG = connectEdge(incomingG, {
      id: inEdgeId,
      kind: 'step',
      fromStepId: 'merge',
      fromPort: 'merged',
      toStepId: 'rename',
      toPort: 'input',
    });
    expect(validateComposerGraph(augCatalog, incomingG).composition).toBe('compatible');

    const badIncoming = updateStepConfig(incomingG, 'rename', { format: 'vcf', unmappedPolicy: 'reject' });
    const badInVal = validateComposerGraph(augCatalog, badIncoming);
    expect(badInVal.composition).toBe('incompatible');
    expect(badInVal.edgeStatusById[inEdgeId]?.compatible).toBe(false);
  });
});
