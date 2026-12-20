import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { extractHeadings } from '../components/markdown-helpers.ts';
import { findDecision } from './decisions.ts';
import {
  EXPERIMENTAL_TOOL_GRADUATION_META,
  ROADMAP_HORIZONS,
  USABLE_TODAY_WEDGES,
  graduationMetaForTool,
} from './roadmapTracks.ts';

describe('roadmapTracks', () => {
  it('links every goal card to a real heading and its GitHub milestone in docs/roadmap.md', () => {
    const roadmapPath = resolve(process.cwd(), '../docs/roadmap.md');
    const roadmapSource = readFileSync(roadmapPath, 'utf8');
    const headingIds = new Set(extractHeadings(roadmapSource).map((heading) => `#${heading.id}`));

    expect(ROADMAP_HORIZONS.length).toBe(3);
    for (const horizon of ROADMAP_HORIZONS) {
      expect(headingIds.has(horizon.anchor), `missing heading for anchor ${horizon.anchor}`).toBe(true);
      expect(horizon.trackerHref, `missing milestone link for ${horizon.id}`).toMatch(
        /^https:\/\/github\.com\/gmAnthony\/Moonwater\/milestone\/\d+$/,
      );
      expect(roadmapSource.includes(horizon.trackerHref ?? ''), `roadmap.md must link ${horizon.trackerHref}`).toBe(true);
      expect(horizon.highlights.length).toBeGreaterThan(0);
      expect(horizon.exitCriterion.length).toBeGreaterThan(0);
    }
  });

  it('provides explicit graduation metadata and valid ADR links for every 0.x Moonwater tool in the sealed snapshot', () => {
    const snapshotPath = resolve(process.cwd(), 'public/catalog/snapshot.json');
    const snapshot = JSON.parse(readFileSync(snapshotPath, 'utf8')) as {
      tools: Array<{ ref: { id: string; version: string } }>;
    };
    const zeroXTools = snapshot.tools
      .filter((tool) => tool.ref.id.startsWith('moonwater.') && tool.ref.version.startsWith('0.'))
      .map((tool) => tool.ref.id);

    for (const toolId of zeroXTools) {
      expect(
        EXPERIMENTAL_TOOL_GRADUATION_META[toolId],
        `missing explicit graduation entry for ${toolId}`,
      ).toBeDefined();
      const meta = graduationMetaForTool(toolId);
      expect(findDecision(meta.adrSlug), `missing ADR ${meta.adrSlug} for ${toolId}`).toBeDefined();
      expect(meta.remainingGate.length).toBeGreaterThan(0);
    }
  });

  it('points every Usable Today workflow wedge to a valid sealed tool, recipe, or composer route', () => {
    const snapshotPath = resolve(process.cwd(), 'public/catalog/snapshot.json');
    const documentsPath = resolve(process.cwd(), 'public/catalog/documents.json');
    const snapshot = JSON.parse(readFileSync(snapshotPath, 'utf8')) as {
      tools: Array<{ ref: { id: string } }>;
    };
    const documents = JSON.parse(readFileSync(documentsPath, 'utf8')) as {
      recipes: Array<{ ref: { id: string } }>;
    };
    const validRoutes = new Set<string>([
      '/recipes/composer',
      ...snapshot.tools.map((tool) => `/tools/${tool.ref.id}`),
      ...documents.recipes.map((recipe) => `/recipes/${recipe.ref.id}`),
    ]);

    expect(USABLE_TODAY_WEDGES.length).toBe(4);
    for (const wedge of USABLE_TODAY_WEDGES) {
      expect(validRoutes.has(wedge.primaryHref), `invalid route ${wedge.primaryHref}`).toBe(true);
      if (wedge.secondaryHref) {
        expect(validRoutes.has(wedge.secondaryHref), `invalid route ${wedge.secondaryHref}`).toBe(true);
      }
    }
  });
});
