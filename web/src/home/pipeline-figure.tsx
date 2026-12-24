import { useEffect, useId, useRef, useState } from 'react';
import { Pause, Play } from 'lucide-react';
import { Button } from '../components/ui/button.tsx';
import { cn } from '../lib/utils.ts';
import { prefersReducedMotion, useTicker } from './motion-context.ts';

/*
 * Schematic of the released `fastq-qc-bundle` recipe: seq-filter reads the
 * FASTQ once and its output is shared by three consumers over bounded pipes.
 * Each pipe is a shift register of slots; a filled slot is a chunk in flight.
 * The three branches light up together because they share the same chunks
 * (ADR-0009). It is a drawing of the design, not a recording of a run.
 */

const SLOTS = 8;
const SLOT = 11;
const GAP = 4;
const PITCH = SLOT + GAP;
const PIPE_WIDTH = SLOTS * PITCH - GAP;

/** Chunks arriving from disk (1 = a chunk). */
const INPUT = [1, 1, 0, 1, 1, 0, 1, 1, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0];
/** What survives the filter: same rhythm, some chunks dropped. */
const FILTERED = INPUT.map((bit, i) => (bit && i % 5 !== 3 ? 1 : 0));
const PERIOD = INPUT.length;
const STATIC_TICK = 11;

const IN_X = 104;
const FILTER_X = IN_X + PIPE_WIDTH + 14;
const FORK_X = FILTER_X + 100 + 26;
const BRANCH_X = FORK_X + 14;
const CONSUMER_X = BRANCH_X + PIPE_WIDTH + 14;
const CONSUMER_W = 92;
const ROWS = [44, 112, 180];
const MID = ROWS[1];
const OUT_X = CONSUMER_X + CONSUMER_W + 34;

function Pipe({ x, y, bits, tick, delay, label }: { x: number; y: number; bits: number[]; tick: number; delay: number; label?: string }) {
  return (
    <g>
      {label ? (
        <text x={x} y={y - 14} className="mw-fig-note">
          {label}
        </text>
      ) : null}
      {Array.from({ length: SLOTS }, (_, slot) => {
        const on = bits[(((tick - slot - delay) % PERIOD) + PERIOD) % PERIOD] === 1;
        return <rect key={slot} x={x + slot * PITCH} y={y - SLOT / 2} width={SLOT} height={SLOT} rx={1.5} className={cn('mw-slot', on && 'mw-slot-on')} />;
      })}
    </g>
  );
}

function Node({ x, y, w, label }: { x: number; y: number; w: number; label: string }) {
  return (
    <g>
      <rect x={x} y={y - 15} width={w} height={30} rx={3} className="mw-node" />
      <text x={x + w / 2} y={y + 4} textAnchor="middle" className="mw-fig-label">
        {label}
      </text>
    </g>
  );
}

export function PipelineFigure() {
  const id = useId();
  const ref = useRef<SVGSVGElement>(null);
  const [playing, setPlaying] = useState(() => !prefersReducedMotion());
  const [visible, setVisible] = useState(() => typeof IntersectionObserver === 'undefined');

  useEffect(() => {
    const node = ref.current;
    if (!node || typeof IntersectionObserver === 'undefined') return undefined;
    const observer = new IntersectionObserver((entries) => setVisible(entries.some((entry) => entry.isIntersecting)), { threshold: 0.1 });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  const tick = useTicker(PERIOD * 64, 380, STATIC_TICK, playing && visible);

  return (
    <figure className="mw-figure" data-motion={playing ? 'playing' : 'paused'}>
      <div className="overflow-x-auto">
      <svg ref={ref} viewBox="-4 0 780 224" role="img" aria-labelledby={`${id}-t ${id}-d`} className="mw-svg h-auto w-full min-w-[34rem]">
        <title id={`${id}-t`}>Schematic of the fastq-qc-bundle recipe</title>
        <desc id={`${id}-d`}>
          A FASTQ file streams through a bounded pipe into seq-filter. Its output is shared, chunk for chunk, by seq-stats, seq-qual and
          seq-kmer, each fed through its own bounded pipe, and the three results are written to one JSON bundle.
        </desc>

        <text x={0} y={MID - 22} className="mw-fig-note">input</text>
        <text x={0} y={MID + 4} className="mw-fig-label">reads.fastq</text>

        <line x1={IN_X - 10} y1={MID} x2={FILTER_X} y2={MID} className="mw-wire" />
        <Pipe x={IN_X} y={MID} bits={INPUT} tick={tick} delay={0} label="bounded pipe" />
        <Node x={FILTER_X} y={MID} w={100} label="seq-filter" />

        <path d={`M ${FILTER_X + 100} ${MID} H ${FORK_X} M ${FORK_X} ${ROWS[0]} V ${ROWS[2]}`} className="mw-wire" />
        {ROWS.map((y) => (
          <line key={y} x1={FORK_X} y1={y} x2={CONSUMER_X} y2={y} className="mw-wire" />
        ))}
        {ROWS.map((y, row) => (
          <Pipe key={y} x={BRANCH_X} y={y} bits={FILTERED} tick={tick} delay={SLOTS + 2} label={row === 0 ? 'shared chunks' : undefined} />
        ))}
        {['seq-stats', 'seq-qual', 'seq-kmer'].map((label, row) => (
          <Node key={label} x={CONSUMER_X} y={ROWS[row]} w={CONSUMER_W} label={label} />
        ))}

        <path
          d={ROWS.map((y) => `M ${CONSUMER_X + CONSUMER_W} ${y} H ${OUT_X - 18} V ${MID}`).join(' ') + ` M ${OUT_X - 18} ${MID} H ${OUT_X}`}
          className="mw-wire"
        />
        <text x={OUT_X + 6} y={MID - 22} className="mw-fig-note">output</text>
        <text x={OUT_X + 6} y={MID + 4} className="mw-fig-label">bundle.json</text>
      </svg>
      </div>
      <figcaption className="mt-4 flex items-start justify-between gap-4 border-t pt-3 text-xs leading-5 text-muted-foreground">
        <span>
          <span className="font-medium text-foreground">fastq-qc-bundle</span>, schematic. The file is read and filtered once; each filled square is a chunk
          in flight. Real pipes hold 16 × 64 KiB by default.
        </span>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="-mt-1 -mr-2 h-7 shrink-0 px-2 text-xs text-muted-foreground"
          aria-pressed={!playing}
          onClick={() => setPlaying((value) => !value)}
        >
          {playing ? <Pause aria-hidden="true" /> : <Play aria-hidden="true" />}
          {playing ? 'Pause' : 'Play'}
        </Button>
      </figcaption>
    </figure>
  );
}
