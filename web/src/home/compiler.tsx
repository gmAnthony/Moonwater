import { Fragment, type ReactNode } from 'react';
import { ArrowDown, ArrowRight } from 'lucide-react';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { cn } from '../lib/utils.ts';
import { FUSION_ROWS, speedup, type FusionRow } from './fusion.ts';
import { Reveal } from './reveal.tsx';
import './compiler.css';

type Stage = { name: string; caption: string; ours?: boolean; body: ReactNode };

/** The fastq-qc-bundle recipe as each stage sees it (recipes/fastq-qc-bundle.json). */
const STAGES: readonly Stage[] = [
  {
    name: 'Recipe',
    caption: '4 steps, each parses the reads',
    body: (
      <ul className="mw-num space-y-1 text-xs">
        <li className="mw-chip">seq-filter</li>
        {['seq-stats', 'seq-qual', 'seq-kmer'].map((tool) => (
          <li key={tool} className="mw-chip ml-4">{tool}</li>
        ))}
      </ul>
    ),
  },
  {
    name: 'Moonwater IR',
    caption: '1 kernel: read once, feed 3',
    ours: true,
    body: (
      <div className="mw-num space-y-2 text-xs">
        <p className="mw-chip mw-chip-ink">SeqFilterFanout</p>
        <p className="pl-1 text-[0.6875rem] opacity-75">stats · qual · kmer</p>
      </div>
    ),
  },
  {
    name: 'Rust',
    caption: 'Readable, no unsafe code',
    body: (
      <pre className="mw-num overflow-hidden text-[0.625rem] leading-5 whitespace-pre">
        {'#![forbid(unsafe_code)]\n\nfn run_fused_seq_fanout_0(\n  …\n)'}
      </pre>
    ),
  },
  {
    name: 'Machine code',
    caption: 'Built by rustc and LLVM',
    body: (
      <ul className="mw-num space-y-1 text-xs">
        <li className="mw-chip">native binary</li>
        <li className="mw-chip">WebAssembly</li>
      </ul>
    ),
  },
];

const VERBS = ['plan', 'emit', 'compile'] as const;

/** Source → Moonwater IR → Rust → machine code, for one real recipe. */
export function CompilerPipeline() {
  return (
    <Reveal>
      <ol className="mw-stagger mw-compile grid gap-3 lg:items-stretch">
        {STAGES.map((stage, index) => (
          <Fragment key={stage.name}>
            {index > 0 ? (
              <li aria-hidden="true" className="mw-compile-arrow flex items-center justify-center gap-1.5 text-[0.6875rem] text-muted-foreground">
                <span className="mw-num">{VERBS[index - 1]}</span>
                <ArrowRight className="hidden size-3.5 lg:block" />
                <ArrowDown className="size-3.5 lg:hidden" />
              </li>
            ) : null}
            <li className="flex flex-col gap-2">
              <p className="flex items-baseline gap-2 text-sm font-medium">
                <span className="mw-num text-xs text-muted-foreground">{String(index + 1).padStart(2, '0')}</span>
                {stage.name}
              </p>
              <div className={cn('mw-compile-block lg:min-h-28 flex-1 rounded-sm p-3', stage.ours && 'mw-compile-ours')}>{stage.body}</div>
              <p className="text-xs leading-5 text-muted-foreground">{stage.caption}</p>
            </li>
          </Fragment>
        ))}
      </ol>
    </Reveal>
  );
}

function Bars({ row }: { row: FusionRow }) {
  const fusedShare = Number(row.fused4.wallMs) / Number(row.unfused4.wallMs);
  return (
    <div className="space-y-1.5">
      <div className="flex items-center gap-2">
        <span aria-hidden="true" className="mw-hbar block" style={{ width: `${fusedShare * 100}%` }} />
        <span className="mw-num shrink-0 text-xs">{row.fused4.wallMs}</span>
      </div>
      <div className="flex items-center gap-2">
        <span aria-hidden="true" className="mw-hbar mw-hbar-grey block w-full" />
        <span className="mw-num shrink-0 text-xs text-muted-foreground">{row.unfused4.wallMs}</span>
      </div>
    </div>
  );
}

/** Fused against unfused, per recipe: wall time at four threads and peak memory. */
export function FusionTable() {
  return (
    <Reveal>
      <Table className="mw-table min-w-[40rem]">
        <TableHeader>
          <TableRow>
            <TableHead>Recipe</TableHead>
            <TableHead className="w-[38%]">
              ms, 4 threads: <span className="text-foreground">fused</span> / unfused
            </TableHead>
            <TableHead className="text-right">Faster</TableHead>
            <TableHead className="text-right">Peak memory, MiB</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {FUSION_ROWS.map((row) => (
            <TableRow key={row.recipe}>
              <TableCell>
                <span className="mw-num block text-xs font-medium">{row.recipe}</span>
                <span className="block text-[0.6875rem] text-muted-foreground">
                  {row.chain} · {Math.round(Number(row.inputMB))} MB
                </span>
              </TableCell>
              <TableCell>
                <Bars row={row} />
              </TableCell>
              <TableCell className="mw-num text-right font-semibold">{speedup(row).toFixed(1)}×</TableCell>
              <TableCell className="mw-num text-right text-xs whitespace-nowrap">
                <span className="text-muted-foreground">{row.unfused4.rssMiB} →</span> {row.fused4.rssMiB}
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </Reveal>
  );
}
