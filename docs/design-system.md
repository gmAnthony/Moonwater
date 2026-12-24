# Moonwater design system

The look of moonwater.dev, in one page. The home page sets the direction; every other page
uses the same pieces at a smaller size. The decisions behind it are in
[ADR-0003](decisions/0003-catalog-ui-shadcn.md) and the maintainer's notes on PRs #151 and #155.

## Principles

1. **Say the one thing that matters.** Each screen leads with what a scientist needs to decide
   or act. Detail goes behind a link, a tooltip, a collapsible or a tab.
2. **Ink on paper.** White, a neutral grey ramp and black ink. Color only means status.
3. **Rules, not boxes.** Content is separated by horizontal rules, like a printed journal.
   Boxes are for things you operate.
4. **One flourish.** The grey dithered water is the only decorative motion. Nothing else
   animates unless it shows data arriving.
5. **Real data only.** No sample numbers, no placeholder charts. Provisional figures say so.

## Tokens

All tokens live in `web/src/index.css`. Use the Tailwind names, not raw values.

| Token | Use |
| --- | --- |
| `--foreground` / `--ink` | Text, Moonwater's marks in charts, primary buttons |
| `--muted-foreground` | Secondary text: ledes, captions, meta lines |
| `--rule` | The heavier rule that opens a section or table (`.mw-rule`, `.mw-table`) |
| `--border` | Hairlines between rows and around controls |
| `--grey` | Comparison marks in charts, the water dots' family |
| `--faint` | Grid lines, inactive marks |
| `--success`, `--warning`, `--destructive` | Status only: badges, run state |

Radius is `--radius` (0.5 rem). No shadows beyond shadcn's `shadow-xs` on controls. Light mode only.

## Type

IBM Plex Sans for words; IBM Plex Mono for ids, versions, hashes, numbers, code and meta lines.

| Role | Classes |
| --- | --- |
| Home hero title | `text-6xl font-medium tracking-[-0.035em]` |
| Page title (`PageHeader`) | `text-[2.5rem] font-medium tracking-[-0.03em] text-balance` |
| Home chapter title | `text-[2.5rem] font-medium tracking-[-0.025em]` |
| Section heading (`SectionHeading`) | `text-lg font-medium tracking-tight` |
| Body | `text-sm` (lists, tables) or `text-base leading-7` (ledes) |
| Meta line | `font-mono text-xs text-muted-foreground`, parts joined with ` · ` |
| Numbers | `.mw-num` (mono, tabular figures) |

Headings are sentence case and use `font-medium`, never `font-semibold`.
No all-caps eyebrow labels.

## Layout

- Reading width is `max-w-3xl` (about 70 characters); ledes are `max-w-2xl`.
- Page sections are separated by `space-y-8` to `space-y-10`; a section opens with `.mw-rule`
  or `SectionHeading rule`.
- Lists of things (recipes, decisions) are ruled lists: `ul.mw-rule.divide-y`, one row per item,
  name on the left, mono meta on the right, summary clamped to two lines.
- Tables are journal tables: `<Table className="mw-table">`, no outer box.
- A card laid out editorially (roadmap, validation) uses `EDITORIAL_CARD`: no box, a rule on top.
- Keep the shadcn `Card` box for controls and things you operate: the run panel, parameter
  forms, input and output ports.
- A grey notice (`rounded-lg border bg-muted/30 p-4`) is for one honest caveat per page, such as
  "not scientifically validated". Not for marketing copy.

## Components

Use the shadcn/ui component for every element it covers (`web/src/components/ui/`, ADR-0003).
Shared Moonwater pieces are in `web/src/components/design.tsx`:

- `PageHeader`: meta line (`eyebrow`), title, one-sentence lede, optional actions. Draws the
  water flourish by default; pass `flourish={false}` where it would compete with content.
- `SectionHeading`, `StatusBadge`, `Mono`, `Hash`, `CodeBlock`, `InlineCode`, `Field`,
  `DefinitionList`, `ComplexitySummary`.

## The flourish

`web/src/components/water.tsx` draws grey dither blocks (4 × 4 px cells through a Bayer matrix)
over a slow swell, with ripples where the visitor clicks.

- `variant="hero"`: the home hero, tall, dots reaching behind the left column.
- `variant="band"`: page headers, short, left side kept clear for the title.
- It pauses off-screen and in background tabs. With reduced motion the swell is still and only a
  click ripples.
- Use it only behind page headers. Don't add other background animation.

## Writing

- **Lede: one sentence**, two at most. Say what the page is for, not everything on it.
- **List summaries: two lines.** Clamp with `line-clamp-2`; the full text is on the detail page.
- **No jargon walls.** Leave out ADR numbers, gate numbers, type ids and acronyms unless the reader
  needs them to act. Link to the decision instead of restating it.
- **No duplication.** If the roadmap lists the runnable workflows, the tools page doesn't repeat them.
- **Moonwater is a tool library.** Never describe it as a platform that runs pipelines.
- **Honest scope.** State the aim (pipelines on everyday computers and in the browser), never
  clinical validation. Say "provisional" when a figure is.
- **No Big-O in summaries.** Plain language in the table; formulas go in the tooltip and on the
  Contract tab.
- Prefer numbers to adjectives: "2.9 MiB median peak memory", not "tiny".

## Checklist for a new page or section

- [ ] Opens with `PageHeader`: sentence-case title and a one-sentence lede.
- [ ] Sections open with a rule; no box around reading content.
- [ ] Ids, versions and numbers are mono.
- [ ] Color appears only on status.
- [ ] Every paragraph earns its place; anything over three lines has been cut or moved behind a link.
- [ ] Every figure comes from a committed record and says where.
