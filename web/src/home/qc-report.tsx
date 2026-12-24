import { useId, useState } from 'react';
import { Check, ChevronDown, X } from 'lucide-react';
import { CodeBlock } from '../components/design.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '../components/ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { githubBlobUrl } from '../lib/links.ts';
import { cn } from '../lib/utils.ts';
import type { QcReport } from './qc-report-data.ts';
import { stagger } from './motion-context.ts';
import { Reveal } from './reveal.tsx';
import { COMPARED, REAL_RECORD_PATH, REAL_REPRODUCE, REAL_SAMPLE, REAL_SCRIPT_PATH, SEQKIT_STATS } from './real-data.ts';

const fmt = (value: number) => value.toLocaleString('en-US');
const pct1 = (value: number | null) => (value === null ? '–' : `${value.toFixed(1)}%`);

/** A visual summary of the fastq-qc-bundle output: tiles, quality, composition, k-mers. */
export function QcReportView({ report }: { report: QcReport }) {
  const tiles: Array<{ label: string; value: string; note?: string }> = [
    { label: 'Reads', value: fmt(report.reads) },
    { label: 'Bases', value: report.bases >= 1e6 ? `${(report.bases / 1e6).toFixed(1)} Mb` : fmt(report.bases) },
    { label: 'GC content', value: pct1(report.gcPercent) },
    { label: 'Bases ≥ Q30', value: pct1(report.q30Percent), note: report.q20Percent !== null ? `${pct1(report.q20Percent)} ≥ Q20` : undefined },
    {
      label: 'Read length',
      value: report.minLength !== null && report.maxLength !== null ? `${report.minLength}–${report.maxLength}` : '–',
      note: report.n50 !== null ? `N50 ${report.n50} bp` : undefined,
    },
  ];

  return (
    <div className="space-y-8" data-testid="qc-report">
      <dl className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border bg-border sm:grid-cols-5">
        {tiles.map((tile) => (
          <div key={tile.label} className="flex flex-col-reverse justify-end gap-1 bg-background p-4 last:col-span-2 sm:last:col-span-1">
            <dt className="text-xs text-muted-foreground">
              {tile.label}
              {tile.note ? <span className="mw-num block text-[0.6875rem]">{tile.note}</span> : null}
            </dt>
            <dd className="mw-num text-2xl font-medium tracking-tight">{tile.value}</dd>
          </div>
        ))}
      </dl>

      <div className="grid gap-10 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <figure className="space-y-2">
          <figcaption className="text-sm font-medium">
            Base quality <span className="font-normal text-muted-foreground">· share of bases at each Phred score{report.medianQ !== null ? `, median Q${report.medianQ}` : ''}</span>
          </figcaption>
          <Reveal>
            <QualityHistogram bins={report.qHistogram} />
          </Reveal>
        </figure>

        <div className="space-y-8">
          <figure className="space-y-3">
            <figcaption className="text-sm font-medium">Base composition</figcaption>
            <Composition bases={report.bases4} />
          </figure>
          <figure className="space-y-3">
            <figcaption className="text-sm font-medium">
              Most common {report.k}-mers <span className="font-normal text-muted-foreground">· {report.distinctKmers} distinct, strand-collapsed</span>
            </figcaption>
            <TopKmers kmers={report.topKmers} total={report.totalKmers} />
          </figure>
        </div>
      </div>
    </div>
  );
}

function QualityHistogram({ bins }: { bins: QcReport['qHistogram'] }) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  if (!bins.length) return null;
  const W = 480;
  const H = 170;
  const L = 34;
  const B = 22;
  const T = 14;
  const total = bins.reduce((sum, bin) => sum + bin.count, 0) || 1;
  const maxQ = Math.max(41, ...bins.map((bin) => bin.q));
  const maxShare = Math.max(...bins.map((bin) => bin.count / total));
  const yMax = Math.max(0.1, Math.ceil(maxShare * 10) / 10);
  const slot = (W - L) / (maxQ + 1);
  const x = (q: number) => L + q * slot;
  const y = (share: number) => T + (1 - share / yMax) * (H - T - B);
  const gridShares = [0, yMax / 2, yMax];
  const hovered = hover !== null ? bins.find((bin) => bin.q === hover) : undefined;
  const q30Share = bins.filter((bin) => bin.q >= 30).reduce((sum, bin) => sum + bin.count, 0) / total;

  return (
    <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-labelledby={`${id}-t`} className="mw-chart mw-svg h-auto w-full" onMouseLeave={() => setHover(null)}>
      <title id={`${id}-t`}>{`Base quality histogram over Phred scores ${bins[0].q} to ${bins[bins.length - 1].q}; ${(q30Share * 100).toFixed(1)}% of bases at Q30 or above.`}</title>
      {gridShares.map((share) => (
        <g key={share}>
          <line x1={L} x2={W} y1={y(share)} y2={y(share)} className={share === 0 ? 'mw-axis' : 'mw-grid'} />
          <text x={L - 6} y={y(share) + 3.5} textAnchor="end">{`${Math.round(share * 100)}%`}</text>
        </g>
      ))}
      <line x1={x(30)} x2={x(30)} y1={T - 6} y2={H - B} className="mw-median" />
      <text x={x(30) + 4} y={T - 2}>Q30</text>
      {bins.map((bin) => {
        const share = bin.count / total;
        const top = y(share);
        return (
          <g key={bin.q} onMouseEnter={() => setHover(bin.q)}>
            <rect x={x(bin.q)} y={T} width={slot} height={H - T - B} fill="transparent" />
            <rect
              x={x(bin.q) + 1}
              y={top}
              width={Math.max(1, slot - 2)}
              height={Math.max(0.5, H - B - top)}
              rx={1}
              className={cn('mw-col mw-rise', bin.q < 30 && 'mw-col-low', hover === bin.q && 'mw-col-hover')}
              style={stagger(bin.q / maxQ, 500, 60)}
            />
          </g>
        );
      })}
      {[0, 10, 20, 30, 40].filter((q) => q <= maxQ).map((q) => (
        <text key={q} x={x(q) + slot / 2} y={H - 6} textAnchor="middle">{q}</text>
      ))}
      {hovered ? (
        <text x={W} y={T - 2} textAnchor="end" className="mw-chart-value mw-halo">
          {`Q${hovered.q}: ${((hovered.count / total) * 100).toFixed(2)}% · ${fmt(hovered.count)} bases`}
        </text>
      ) : null}
    </svg>
  );
}

function Composition({ bases }: { bases: QcReport['bases4'] }) {
  const total = bases.reduce((sum, entry) => sum + entry.count, 0) || 1;
  const shown = bases.filter((entry) => entry.count > 0);
  return (
    <div className="space-y-2">
      <div className="flex h-3 gap-0.5 overflow-hidden rounded-sm" aria-hidden="true">
        {shown.map((entry) => (
          <span key={entry.base} className={cn('mw-seg', `mw-seg-${entry.base.toLowerCase()}`)} style={{ flexGrow: entry.count }} />
        ))}
      </div>
      <ul className="mw-num grid grid-cols-5 gap-2 text-xs">
        {bases.map((entry) => (
          <li key={entry.base}>
            <span className="font-medium">{entry.base}</span>{' '}
            <span className="text-muted-foreground">{((entry.count / total) * 100).toFixed(entry.base === 'N' ? 2 : 1)}%</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function TopKmers({ kmers, total }: { kmers: QcReport['topKmers']; total: number }) {
  if (!kmers.length) return null;
  const max = kmers[0].count || 1;
  return (
    <ol className="space-y-1.5">
      {kmers.map((entry) => (
        <li key={entry.kmer} className="mw-num grid grid-cols-[3.5rem_minmax(0,1fr)_4rem] items-center gap-3 text-xs">
          <span className="font-medium">{entry.kmer}</span>
          <span className="mw-hbar mw-hbar-thin block" style={{ width: `${(entry.count / max) * 100}%` }} aria-hidden="true" />
          <span className="text-right text-muted-foreground">{total ? `${((entry.count / total) * 100).toFixed(2)}%` : fmt(entry.count)}</span>
        </li>
      ))}
    </ol>
  );
}

const shown = (value: string) => (/^\d{4,}$/.test(value) ? Number(value).toLocaleString('en-US') : value);

/**
 * Puts the numbers computed in this tab beside seqkit's, recorded on the same
 * reads. Only metrics both tools define the same way are compared.
 */
export function SeqkitCheck({ report, outputSha256 }: { report: QcReport; outputSha256?: string }) {
  const rows = COMPARED.map((metric) => {
    const ours = metric.ours(report);
    const theirs = SEQKIT_STATS[metric.key];
    return { ...metric, ours, theirs, same: ours === theirs };
  });
  const agreed = rows.filter((row) => row.same).length;
  const sameBytes = outputSha256 === REAL_SAMPLE.outputSha256;

  return (
    <section aria-labelledby="seqkit-check" className="space-y-4" data-testid="seqkit-check">
      <div className="max-w-3xl space-y-1">
        <h3 id="seqkit-check" className="text-base font-medium">
          {agreed === rows.length ? `Checked against seqkit: all ${rows.length} shared metrics agree` : `Checked against seqkit: ${agreed} of ${rows.length} shared metrics agree`}
        </h3>
        <p className="text-sm leading-6 text-muted-foreground">
          seqkit is a widely used FASTQ toolkit. We ran <span className="mw-num text-foreground">{REAL_SAMPLE.seqkitVersion}</span> on the same reads and recorded what it reported; the
          left column was computed just now, in this tab.
        </p>
      </div>
      <Reveal>
        <Table className="mw-table max-w-2xl">
          <TableHeader>
            <TableRow>
              <TableHead>Metric</TableHead>
              <TableHead className="text-right">Moonwater, this tab</TableHead>
              <TableHead className="text-right">seqkit stats</TableHead>
              <TableHead className="w-10 text-right"><span className="sr-only">Agree</span></TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((row) => (
              <TableRow key={row.key}>
                <TableCell>{row.label}</TableCell>
                <TableCell className="mw-num text-right">{row.ours === null ? '–' : shown(row.ours)}</TableCell>
                <TableCell className="mw-num text-right text-muted-foreground">{shown(row.theirs)}</TableCell>
                <TableCell className="text-right">
                  {row.same ? <Check aria-label="agrees" className="ml-auto size-4 text-success" /> : <X aria-label="differs" className="ml-auto size-4 text-destructive" />}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </Reveal>
      <div className="max-w-3xl space-y-2 text-xs leading-5 text-muted-foreground">
        {sameBytes ? (
          <p>
            The output here is byte-for-byte what <span className="mw-num text-foreground">{REAL_SAMPLE.moonwaterVersion}</span> produces on the command line (SHA-256{' '}
            <span className="mw-num text-foreground">{REAL_SAMPLE.outputSha256.slice(0, 12)}…</span>).
          </p>
        ) : null}
        <p>
          Agreement on one file shows the two tools agree here; it is not a validation of either. Average quality and L50 are left out because seqkit defines them
          differently, and seqkit does not count k-mers.
        </p>
        <Collapsible>
          <CollapsibleTrigger className="group inline-flex items-center gap-1 text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">
            Repeat it yourself <ChevronDown aria-hidden="true" className="size-3 transition-transform group-data-[state=open]:rotate-180" />
          </CollapsibleTrigger>
          <CollapsibleContent className="mt-3 space-y-2">
            <CodeBlock className="text-xs">{REAL_REPRODUCE}</CodeBlock>
            <p>
              Recorded by{' '}
              <a href={githubBlobUrl(REAL_SCRIPT_PATH)} target="_blank" rel="noreferrer" className="text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">
                home_demo_reference.py
              </a>{' '}
              into{' '}
              <a href={githubBlobUrl(REAL_RECORD_PATH)} target="_blank" rel="noreferrer" className="text-foreground underline decoration-border underline-offset-4 hover:decoration-foreground">
                home-demo-hg002.json
              </a>
              .
            </p>
          </CollapsibleContent>
        </Collapsible>
      </div>
    </section>
  );
}
