# ADR-0003: Catalog UI on shadcn/ui, light mode only, real tools only

- **Date:** 2026-12-08
- **Status:** Accepted (maintainer request in the project thread on 2026-12-08; font choice picked by the maintainer the same day)
- **Decision owner:** [Anthony Miller](https://github.com/gmAnthony)
- **Scope:** `web/` (website build dependencies only). Nothing here touches the shipped scientific core, which stays zero-dependency.

## Decisions

1. **UI components follow shadcn/ui.** The catalog uses shadcn/ui-style components copied into
   `web/src/components/ui/` (Button, Badge, Card, Input, Label, NativeSelect, Tabs, Table, Alert,
   Separator, Empty). As with shadcn/ui, the component source is owned in-repo; only the primitives
   it builds on are dependencies.
   **Rule (maintainer, 2026-12-08): every UI element uses the shadcn/ui component when one exists**
   (tooltips, checkboxes, collapsibles, skeletons, selects, tabs, tables, and so on), styled from the
   shadcn source in `web/src/components/ui/`. Hand-rolled UI is only for things shadcn/ui has no
   component for. Adding the Radix primitive that a shadcn component needs is covered by this rule;
   each one is still listed here and in the PR that adds it.
2. **Light mode only.** The Day/Night theme switch and the night palette are removed. The palette
   is the shadcn/ui neutral (white/gray) scale; color is reserved for status badges.
3. **Fonts:** IBM Plex Sans for text and IBM Plex Mono for ids, versions, hashes, code, and data.
   Both are self-hosted through Fontsource (no remote fonts). Martian Mono is removed.
4. **The shipped catalog holds only real tools and recipes.** The labeled development fixtures
   (`dev.byte-census`, `fixture.plan-only`, `fixture.window-count`, `fixture.linear-notes`) are
   sealed into a separate test catalog (`web/e2e/fixture-public/`) that only the Playwright build
   serves (`MOONWATER_PUBLIC_DIR`). They still exercise the workbench paths that real tools do not
   (mismatch, unimplemented policy, trap, cancel, timeout, deprecated, planned, illustrative).

The visual rules that grew from these decisions (tokens, type, layout, copy) are kept in
[docs/design-system.md](../design-system.md).

## Website dependencies (build-time class, Article 10)

| Package | Version | License | Why | Transitive additions |
| --- | --- | --- | --- | --- |
| `@radix-ui/react-tabs` | 1.2.4 | MIT | Accessible tabs with roving focus (shadcn Tabs) | 13 small `@radix-ui/*` internals |
| `@radix-ui/react-slot` | 1.5.3 | MIT | `asChild` on Button (shadcn Button) | `react-compose-refs`, `utils` |
| `class-variance-authority` | 0.7.1 | Apache-2.0 | Component variants (shadcn) | `clsx` |
| `clsx` | 2.1.1 | MIT | Class composition (shadcn `cn`) | none |
| `tailwind-merge` | 3.7.3 | MIT | Class conflict resolution (shadcn `cn`) | none |
| `lucide-react` | 1.89.0 | ISC | shadcn/ui default icon set | none |
| `@fontsource/ibm-plex-sans` | 5.3.1 | OFL-1.1 | Self-hosted sans font | none |
| `@radix-ui/react-tooltip` | 1.4.4 | MIT | shadcn Tooltip (complexity, snapshot badge) | `@floating-ui/*` (4) and small `@radix-ui/*` internals |
| `@radix-ui/react-checkbox` | 1.4.4 | MIT | shadcn Checkbox (boolean parameters) | small `@radix-ui/*` internals |
| `@radix-ui/react-collapsible` | 1.2.4 | MIT | shadcn Collapsible (raw metadata) | small `@radix-ui/*` internals |

Removed: `@fontsource-variable/martian-mono`. Kept: `@fontsource/ibm-plex-mono`, Tailwind CSS.

Not adopted: the `radix-ui` umbrella package (pulls ~70 packages), Radix Select/Dialog/Sheet
(Dialog-based components inject `<style>` tags that the site's `style-src 'self'` CSP blocks; native
`<select>` keeps keyboard and test behavior), `tw-animate-css` (no animated overlays are used).

Replacement strategy: every package above is small and replaceable by in-repo code; the component
source already lives in the repo.
