import { useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { cn } from '../lib/utils.ts';
import { MotionContext, useTicker } from './motion-context.ts';
import {
  SHELF_CAPACITY,
  batchPlace,
  parallelCycleLength,
  parallelSchedule,
  shelfFrames,
  type ParallelBatch,
} from './simulations.ts';

/*
 * Explanatory illustrations for the home page. They are hand-drawn SVG with
 * SMIL motion (continuous flows) or a React ticker (step-by-step models from
 * simulations.ts). None of them is a measurement of a real run.
 */

// ---------------------------------------------------------------------------
// Frame and primitives
// ---------------------------------------------------------------------------

/** Breathing room around each drawing so labels near the edge are never clipped. */
const VIEWBOX_PAD_X = 16;
const VIEWBOX_PAD_Y = 8;

function padViewBox(viewBox: string): string {
  const [x, y, w, h] = viewBox.split(/\s+/).map(Number);
  return `${x - VIEWBOX_PAD_X} ${y - VIEWBOX_PAD_Y} ${w + 2 * VIEWBOX_PAD_X} ${h + 2 * VIEWBOX_PAD_Y}`;
}

type FrameMotion = { frameRef: React.RefObject<SVGSVGElement | null>; active: boolean };

/** Whether an illustration may move: animations are playing page-wide and it is on screen. */
function useFrameMotion(): FrameMotion {
  const { playing } = useContext(MotionContext);
  const ref = useRef<SVGSVGElement>(null);
  // Without IntersectionObserver (old browsers, tests) treat the frame as always visible.
  const [visible, setVisible] = useState(() => typeof IntersectionObserver === 'undefined');

  useEffect(() => {
    const node = ref.current;
    if (!node || typeof IntersectionObserver === 'undefined') return undefined;
    const observer = new IntersectionObserver((entries) => setVisible(entries.some((entry) => entry.isIntersecting)), { threshold: 0.05 });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  const active = playing && visible;

  useLayoutEffect(() => {
    const node = ref.current;
    if (!node || typeof node.pauseAnimations !== 'function') return;
    if (active) node.unpauseAnimations();
    else node.pauseAnimations();
  }, [active]);

  return { frameRef: ref, active };
}

type FrameProps = { viewBox: string; title: string; description: string; children: ReactNode; className?: string };

/** Frame for continuous (SMIL/CSS) illustrations. */
export function AnimFrame(props: FrameProps) {
  const { frameRef, active } = useFrameMotion();
  return <AnimSvg frameRef={frameRef} active={active} {...props} />;
}

/** Frame for step-by-step illustrations that already hold their own `useFrameMotion` (to drive `useTicker`). */
function AnimSvg({ frameRef, active, viewBox, title, description, children, className }: FrameProps & FrameMotion) {
  const id = useId();
  return (
    <svg
      ref={frameRef}
      viewBox={padViewBox(viewBox)}
      role="img"
      aria-labelledby={`${id}-title ${id}-desc`}
      data-active={active ? 'true' : 'false'}
      className={cn('mw-svg h-auto w-full', className)}
    >
      <title id={`${id}-title`}>{title}</title>
      <desc id={`${id}-desc`}>{description}</desc>
      {children}
    </svg>
  );
}

type PacketProps = {
  path: string;
  dur: number;
  begin: number;
  className?: string;
  w?: number;
  h?: number;
  rx?: number;
  keyPoints?: string;
  keyTimes?: string;
  opacity?: { values: string; keyTimes: string };
};

function Packet({ path, dur, begin, className = 'mw-packet', w = 12, h = 8, rx = 2, keyPoints, keyTimes, opacity }: PacketProps) {
  const timing = { dur: `${dur}s`, begin: `${begin}s`, repeatCount: 'indefinite' } as const;
  return (
    <rect x={-w / 2} y={-h / 2} width={w} height={h} rx={rx} className={className}>
      <animateMotion path={path} {...timing} {...(keyPoints && keyTimes ? { keyPoints, keyTimes, calcMode: 'linear' } : {})} />
      {opacity ? <animate attributeName="opacity" values={opacity.values} keyTimes={opacity.keyTimes} {...timing} /> : null}
    </rect>
  );
}

function Node({ x, y, w, h, label, sub, soft, ghost }: { x: number; y: number; w: number; h: number; label: string; sub?: string; soft?: boolean; ghost?: boolean }) {
  return (
    <g>
      <rect x={x} y={y} width={w} height={h} rx={7} className={ghost ? 'mw-node-ghost' : soft ? 'mw-node-soft' : 'mw-node'} />
      <text x={x + w / 2} y={sub ? y + h / 2 - 2 : y + h / 2 + 4} textAnchor="middle" className="mw-label">{label}</text>
      {sub ? <text x={x + w / 2} y={y + h / 2 + 11} textAnchor="middle" className="mw-small">{sub}</text> : null}
    </g>
  );
}

function DocIcon({ x, y, label, sub, w = 34, h = 42 }: { x: number; y: number; label?: string; sub?: string; w?: number; h?: number }) {
  const fold = 9;
  return (
    <g>
      <path d={`M${x} ${y} H${x + w - fold} L${x + w} ${y + fold} V${y + h} H${x} Z`} className="mw-node" />
      <path d={`M${x + w - fold} ${y} V${y + fold} H${x + w}`} className="mw-wire" />
      {[0.38, 0.55, 0.72].map((f) => (
        <line key={f} x1={x + 7} x2={x + w - 7} y1={y + h * f} y2={y + h * f} className="mw-text-lines" />
      ))}
      {label ? <text x={x + w / 2} y={y + h + 14} textAnchor="middle" className="mw-label">{label}</text> : null}
      {sub ? <text x={x + w / 2} y={y + h + 26} textAnchor="middle" className="mw-small">{sub}</text> : null}
    </g>
  );
}

function wavePath(y: number, amp: number, width = 840): string {
  let d = `M-70 ${y} Q-35 ${y - amp} 0 ${y}`;
  for (let x = 70; x <= width; x += 70) d += ` T${x} ${y}`;
  return d;
}

/** Deterministic bars (x offset, width) standing in for a SHA-256 fingerprint. Illustrative only. */
function fingerprintBars(seed: string, count = 22): { offset: number; width: number }[] {
  let state = 2166136261;
  for (const char of seed) state = Math.imul(state ^ char.charCodeAt(0), 16777619) >>> 0;
  const bars: { offset: number; width: number }[] = [];
  let offset = 0;
  for (let index = 0; index < count; index += 1) {
    state = Math.imul(state ^ (state >>> 15), 2246822507) >>> 0;
    const width = 1 + (state % 3);
    bars.push({ offset, width });
    offset += width + 1.5;
  }
  return bars;
}

function Fingerprint({ x, y, seed, h = 14 }: { x: number; y: number; seed: string; h?: number }) {
  return (
    <g aria-hidden="true">
      {fingerprintBars(seed).map((bar, index) => (
        <rect key={index} x={x + bar.offset} y={y} width={bar.width} height={h} className="mw-navy-fill" />
      ))}
    </g>
  );
}

// ---------------------------------------------------------------------------
// Hero: reads stream through two tools beneath a moon reflected in water
// ---------------------------------------------------------------------------

export function HeroFlow() {
  const keep = [0, 1, 3, 4, 6, 7];
  const drop = [2, 5];
  const dur = 5.6;
  const step = dur / 8;
  const dropAt = (196 - 70) / (430 - 70);
  return (
    <AnimFrame
      viewBox="0 0 560 300"
      title="Reads flowing through Moonwater tools"
      description="Sequencing reads leave a FASTQ file one at a time, pass through a filter that drops low-quality reads (shown in amber), then through a statistics tool, while a summary chart builds up on the right. A moon and its reflection sit above gently moving water."
    >
      <g className="mw-wave-slow" opacity={0.35}>
        <path d={wavePath(232, 3)} className="mw-wave-line" />
      </g>
      <g className="mw-wave" opacity={0.5}>
        <path d={wavePath(252, 4)} className="mw-wave-line" />
      </g>
      <g className="mw-wave-slow" opacity={0.3}>
        <path d={wavePath(272, 3)} className="mw-wave-line" />
      </g>

      <circle cx={486} cy={56} r={40} className="mw-ring mw-pulse" />
      <circle cx={486} cy={56} r={26} className="mw-node-soft" />
      <circle cx={477} cy={50} r={4} className="mw-muted-fill" opacity={0.7} />
      <circle cx={493} cy={63} r={2.5} className="mw-muted-fill" opacity={0.7} />
      {[
        { y: 244, w: 46, delay: '0s' },
        { y: 258, w: 32, delay: '-1.2s' },
        { y: 270, w: 20, delay: '-2.4s' },
      ].map((line) => (
        <rect key={line.y} x={486 - line.w / 2} y={line.y} width={line.w} height={2.5} rx={1.25} className="mw-teal-fill mw-shimmer" style={{ animationDelay: line.delay }} />
      ))}

      <DocIcon x={22} y={128} label="reads.fastq" />
      <line x1={60} x2={430} y1={150} y2={150} className="mw-wire" />

      {keep.map((index) => (
        <Packet key={`k${index}`} path="M70,150 H430" dur={dur} begin={-index * step} />
      ))}
      {drop.map((index) => (
        <Packet
          key={`d${index}`}
          path="M70,150 H430"
          dur={dur}
          begin={-index * step}
          className="mw-packet-drop"
          keyPoints={`0;${dropAt.toFixed(3)};${dropAt.toFixed(3)}`}
          keyTimes={`0;${dropAt.toFixed(3)};1`}
          opacity={{ values: '1;1;0;0', keyTimes: `0;${(dropAt - 0.03).toFixed(3)};${(dropAt + 0.02).toFixed(3)};1` }}
        />
      ))}

      <Node x={144} y={128} w={104} h={44} label="seq-filter" sub="drop poor reads" />
      <Node x={286} y={128} w={92} h={44} label="seq-stats" sub="summarise" />

      <rect x={430} y={108} width={110} height={86} rx={8} className="mw-node" />
      <text x={442} y={126} className="mw-label">summary</text>
      <g transform="translate(446 184) scale(1 -1)">
        {[0, 1, 2, 3, 4].map((bar) => (
          <rect key={bar} x={bar * 17} y={0} width={11} height={10} rx={1.5} className="mw-teal-fill">
            <animate attributeName="height" values="6;34;22;44;6" dur={`${dur}s`} begin={`${-bar * 0.9}s`} repeatCount="indefinite" />
          </rect>
        ))}
      </g>
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// One source, many doors
// ---------------------------------------------------------------------------

export function OneSourceAnim() {
  const targets = [
    { y: 36, label: 'command line' },
    { y: 92, label: 'Python package' },
    { y: 148, label: 'browser (WebAssembly)' },
    { y: 204, label: 'Nextflow · Snakemake · WDL' },
  ];
  return (
    <AnimFrame
      viewBox="0 0 560 240"
      title="One implementation, many ways to run it"
      description="A single Rust source file feeds four outputs: a command-line program, a Python package, a WebAssembly module for the browser, and workflow-engine modules. The same code produces the same results through each."
    >
      <DocIcon x={24} y={86} w={56} h={68} label="one Rust source" sub="per tool" />
      {targets.map((target, index) => {
        const path = `M86,120 C 220,120 240,${target.y} 370,${target.y}`;
        return (
          <g key={target.label}>
            <path d={path} className="mw-wire" />
            {[0, 1].map((n) => (
              <Packet key={n} path={path} dur={3.2} begin={-(index * 0.45 + n * 1.6)} w={9} h={9} rx={4.5} />
            ))}
            <Node x={370} y={target.y - 17} w={190} h={34} label={target.label} />
          </g>
        );
      })}
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// 1. Streaming versus loading everything
// ---------------------------------------------------------------------------

export function StreamingAnim() {
  return (
    <AnimFrame
      viewBox="0 0 560 258"
      title="Loading a whole file versus streaming it"
      description="Top: every chunk of a file is loaded into memory before work starts, so the memory gauge fills up with the file. Bottom: chunks pass through the tool one at a time, so the memory gauge stays nearly empty however large the file is."
    >
      <text x={0} y={16} className="mw-label">Load everything first</text>
      <DocIcon x={6} y={44} />
      <line x1={46} x2={378} y1={66} y2={66} className="mw-wire" />
      {[0, 1, 2, 3, 4, 5].map((n) => (
        <Packet key={n} path="M50,66 H374" dur={3} begin={-n * 0.5} className="mw-packet-alt" />
      ))}
      <rect x={380} y={26} width={72} height={82} rx={6} className="mw-node" />
      <g transform="translate(384 104) scale(1 -1)">
        <rect x={0} y={0} width={64} height={0} rx={3} className="mw-navy-fill" opacity={0.85}>
          <animate attributeName="height" values="0;74;74;0" keyTimes="0;0.82;0.96;1" dur="6s" repeatCount="indefinite" />
        </rect>
      </g>
      <rect x={378} y={24} width={76} height={86} rx={7} className="mw-amber-stroke" opacity={0}>
        <animate attributeName="opacity" values="0;0;1;0" keyTimes="0;0.78;0.88;1" dur="6s" repeatCount="indefinite" />
      </rect>
      <text x={416} y={124} textAnchor="middle" className="mw-small">memory in use</text>
      <text x={470} y={70} className="mw-warn-text mw-small">grows with</text>
      <text x={470} y={82} className="mw-warn-text mw-small">the file</text>

      <text x={0} y={148} className="mw-label">Stream</text>
      <DocIcon x={6} y={174} />
      <line x1={46} x2={340} y1={196} y2={196} className="mw-wire" />
      {[0, 1, 2, 3, 4, 5].map((n) => (
        <Packet key={n} path="M50,196 H336" dur={3} begin={-n * 0.5} />
      ))}
      <Node x={176} y={176} w={70} h={40} label="tool" ghost />
      <DocIcon x={300} y={176} w={28} h={36} />
      <rect x={380} y={156} width={72} height={82} rx={6} className="mw-node" />
      <g transform="translate(384 234) scale(1 -1)">
        <rect x={0} y={0} width={64} height={8} rx={3} className="mw-teal-fill">
          <animate attributeName="height" values="7;11;8;10;7" dur="1.5s" repeatCount="indefinite" />
        </rect>
      </g>
      <text x={416} y={252} textAnchor="middle" className="mw-small">memory in use</text>
      <text x={470} y={200} className="mw-strong-text mw-small">stays small</text>
      <text x={470} y={212} className="mw-strong-text mw-small">and flat</text>
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// 2. Bounded shelves and backpressure (frame-by-frame)
// ---------------------------------------------------------------------------

const SHELF = shelfFrames();

export function BackpressureAnim() {
  const { frameRef, active } = useFrameMotion();
  const tick = useTicker(SHELF.length, 650, 13, active);
  const frame = SHELF[tick];
  const slotX = (slot: number) => 166 + slot * 38;
  return (
    <AnimSvg
      frameRef={frameRef}
      active={active}
      viewBox="0 0 560 220"
      title="A fixed-size shelf between two steps"
      description="An upstream step places chunks on a shelf with six slots while a downstream step takes them off. When the downstream step is slow the shelf fills and the upstream step waits instead of piling up data; when it speeds up the shelf drains. Emptied chunks return upstream to be reused."
    >
      <text x={280} y={18} textAnchor="middle" className="mw-small">
        6 slots shown · real default 16 slots × 64 KiB per connection
      </text>
      <Node x={14} y={62} w={112} h={56} label="step 1" sub="decompress" />
      <circle cx={114} cy={74} r={5} className={cn('mw-move', frame.producerWaiting ? 'mw-amber-fill' : 'mw-ok-fill')} />
      <text x={70} y={138} textAnchor="middle" className={frame.producerWaiting ? 'mw-warn-text' : 'mw-small'}>
        {frame.producerWaiting ? 'waiting: shelf full' : 'working'}
      </text>

      <rect x={156} y={78} width={240} height={44} rx={8} className="mw-muted-fill" />
      {Array.from({ length: SHELF_CAPACITY }, (_, slot) => {
        const filled = slot >= SHELF_CAPACITY - frame.fill;
        return <rect key={slot} x={slotX(slot)} y={86} width={30} height={28} rx={4} className={cn('mw-move', filled ? 'mw-teal-fill' : 'mw-bg-fill')} />;
      })}
      <text x={276} y={142} textAnchor="middle" className="mw-small">
        shelf: {frame.fill} of {SHELF_CAPACITY} slots used
      </text>

      <Node x={432} y={62} w={112} h={56} label="step 2" sub="count k-mers" />
      <text x={488} y={138} textAnchor="middle" className={frame.phase === 'slow-consumer' ? 'mw-warn-text' : 'mw-strong-text'}>
        {frame.phase === 'slow-consumer' ? 'slow right now' : 'catching up'}
      </text>

      <line x1={432} x2={126} y1={178} y2={178} className="mw-wire-dashed" opacity={0.4} />
      <text x={280} y={204} textAnchor="middle" className="mw-small">empty chunks go back upstream to be reused</text>
      {frame.consumed > 0 ? (
        <g key={tick} className="mw-return">
          <rect x={420} y={170} width={22} height={16} rx={3} className="mw-muted-fill" />
        </g>
      ) : null}
    </AnimSvg>
  );
}

// ---------------------------------------------------------------------------
// 3. Single-pass fan-out
// ---------------------------------------------------------------------------

export function FanoutAnim() {
  const consumers = [
    { y: 44, label: 'read statistics' },
    { y: 120, label: 'quality summary' },
    { y: 196, label: 'k-mer counts' },
  ];
  const dur = 4;
  return (
    <AnimFrame
      viewBox="0 0 560 240"
      title="One pass shared by three tools"
      description="Reads leave the file once and pass through a filter once. At a split point every chunk is shared with three tools at the same moment, so the file is never read, decompressed or filtered more than once."
    >
      <DocIcon x={30} y={98} label="reads.fastq.gz" />
      <line x1={70} x2={240} y1={120} y2={120} className="mw-wire" />
      {consumers.map((consumer) => (
        <path key={consumer.label} d={`M240,120 C 290,120 300,${consumer.y} 350,${consumer.y} H414`} className="mw-wire" />
      ))}
      {[0, 1, 2, 3, 4].map((n) => (
        <g key={n}>
          <Packet
            path="M74,120 H240"
            dur={dur}
            begin={-n * 0.8}
            keyPoints="0;1;1"
            keyTimes="0;0.5;1"
            opacity={{ values: '1;1;0;0', keyTimes: '0;0.5;0.501;1' }}
          />
          {consumers.map((consumer) => (
            <Packet
              key={consumer.label}
              path={`M240,120 C 290,120 300,${consumer.y} 350,${consumer.y} H414`}
              dur={dur}
              begin={-n * 0.8}
              keyPoints="0;0;1"
              keyTimes="0;0.5;1"
              opacity={{ values: '0;0;1;1', keyTimes: '0;0.499;0.5;1' }}
            />
          ))}
        </g>
      ))}
      <Node x={110} y={100} w={88} h={40} label="seq-filter" ghost />
      <circle cx={240} cy={120} r={4} className="mw-navy-fill" />
      {consumers.map((consumer) => (
        <Node key={consumer.label} x={414} y={consumer.y - 18} w={138} h={36} label={consumer.label} />
      ))}
      <text x={150} y={176} textAnchor="middle" className="mw-strong-text mw-small">read once · unpack once</text>
      <text x={150} y={189} textAnchor="middle" className="mw-strong-text mw-small">filter once</text>
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// 4. Waves: build the small index first, then stream the large file
// ---------------------------------------------------------------------------

const WAVE_CYCLE = 15;
const WAVE_BUILD_TICKS = 5;

export function WavesAnim() {
  const { frameRef, active } = useFrameMotion();
  const tick = useTicker(WAVE_CYCLE, 600, 9, active);
  const progress = Math.min(1, tick / WAVE_BUILD_TICKS);
  const ready = tick >= WAVE_BUILD_TICKS;
  return (
    <AnimSvg
      frameRef={frameRef}
      active={active}
      viewBox="0 0 560 250"
      title="Recipe waves: prepare the small input, then stream the large one"
      description="In wave zero, a small gene-panel BED file is turned into a lookup index while the large BAM file waits untouched on disk. Once the index is ready, wave one streams the BAM file past the index through a bounded pipe to produce a coverage report."
    >
      <text x={0} y={16} className="mw-label">Wave 0 · prepare</text>
      <DocIcon x={6} y={34} label="panel.bed" sub="small" />
      <line x1={46} x2={128} y1={56} y2={56} className="mw-wire" />
      <Node x={128} y={36} w={148} h={40} label="build target index" />
      <rect x={128} y={84} width={148} height={6} rx={3} className="mw-muted-fill" />
      <rect x={128} y={84} width={148} height={6} rx={3} className="mw-teal-fill mw-grow-x" style={{ transform: `scaleX(${progress})` }} />
      <text x={290} y={60} className={ready ? 'mw-ok-text' : 'mw-small'}>{ready ? 'index ready ✓' : 'building…'}</text>

      <path d="M202,92 V156 H312" className="mw-wire-dashed" />
      <text x={210} y={128} className="mw-small">cut-point: wait until ready</text>

      <text x={0} y={136} className="mw-label">Wave 1 · stream</text>
      <DocIcon x={6} y={154} label="sample.bam" sub="large" />
      <line x1={46} x2={312} y1={176} y2={176} className="mw-wire" />
      <line x1={406} x2={470} y1={176} y2={176} className="mw-wire" />
      <g className="mw-fade" opacity={ready ? 1 : 0}>
        {[0, 1, 2, 3, 4, 5, 6].map((n) => (
          <Packet key={n} path="M50,176 H470" dur={3.5} begin={-n * 0.5} />
        ))}
      </g>
      <text x={196} y={206} textAnchor="middle" className={ready ? 'mw-strong-text mw-small' : 'mw-small'}>
        {ready ? 'streaming through a bounded pipe' : 'waits on disk, not read early'}
      </text>
      <Node x={312} y={156} w={94} h={40} label="bam-depth" ghost />
      <DocIcon x={474} y={156} w={30} h={38} label="coverage" />
    </AnimSvg>
  );
}

// ---------------------------------------------------------------------------
// 5. Deterministic parallelism with a reorder buffer (frame-by-frame)
// ---------------------------------------------------------------------------

const BATCHES = parallelSchedule();
const PARALLEL_CYCLE = parallelCycleLength(BATCHES);
const LAST_EMIT = Math.max(...BATCHES.map((batch) => batch.emit));

function batchXY(batch: ParallelBatch, tick: number): { x: number; y: number; fill: string; progress?: number } {
  const place = batchPlace(batch, BATCHES, tick);
  switch (place.where) {
    case 'queue':
      return { x: 28, y: 42 + place.slot * 24, fill: 'mw-muted-fill' };
    case 'worker':
      return { x: 196, y: 50 + place.worker * 46, fill: 'mw-teal-soft-fill', progress: place.progress };
    case 'buffer':
      return { x: 346, y: 42 + place.slot * 24, fill: 'mw-navy-soft-fill' };
    case 'output':
      return { x: 470, y: 42 + place.slot * 24, fill: 'mw-teal-fill' };
  }
}

export function ParallelAnim() {
  const { frameRef, active } = useFrameMotion();
  const tick = useTicker(PARALLEL_CYCLE, 720, 4, active);
  const done = tick >= LAST_EMIT;
  return (
    <AnimSvg
      frameRef={frameRef}
      active={active}
      viewBox="0 0 560 270"
      title="Four threads, results always in the original order"
      description="Eight numbered batches are handed to four threads. Because the batches take different amounts of work, they finish out of order. A reorder area holds early finishers until every earlier batch is done, so the output always comes out as one, two, three and so on, and its fingerprint matches a single-threaded run."
    >
      <text x={46} y={24} textAnchor="middle" className="mw-label">input</text>
      <text x={250} y={24} textAnchor="middle" className="mw-label">4 threads</text>
      <text x={364} y={24} textAnchor="middle" className="mw-label">reorder</text>
      <text x={488} y={24} textAnchor="middle" className="mw-label">output</text>
      {[0, 1, 2, 3].map((worker) => (
        <g key={worker}>
          <rect x={186} y={42 + worker * 46} width={128} height={34} rx={6} className="mw-node-ghost" />
          <text x={178} y={63 + worker * 46} textAnchor="end" className="mw-small">thread {worker + 1}</text>
        </g>
      ))}
      {BATCHES.map((batch) => {
        const spot = batchXY(batch, tick);
        return (
          <g key={batch.id} className="mw-move" style={{ transform: `translate(${spot.x}px, ${spot.y}px)` }}>
            <rect x={0} y={0} width={36} height={18} rx={4} className={cn('mw-move', spot.fill)} />
            <text x={18} y={13} textAnchor="middle" className={spot.fill === 'mw-teal-fill' ? 'mw-on-teal' : 'mw-label'}>{batch.id}</text>
            {spot.progress !== undefined ? (
              <>
                <rect x={44} y={6} width={50} height={6} rx={3} className="mw-muted-fill" />
                <rect x={44} y={6} width={50} height={6} rx={3} className="mw-teal-fill mw-grow-x" style={{ transform: `scaleX(${spot.progress})` }} />
              </>
            ) : null}
          </g>
        );
      })}
      <g className="mw-fade" opacity={done ? 1 : 0}>
        <rect x={150} y={232} width={260} height={30} rx={8} className="mw-node" />
        <Fingerprint x={160} y={240} seed="moonwater" />
        <text x={400} y={252} textAnchor="end" className="mw-ok-text">same as 1 thread ✓</text>
      </g>
    </AnimSvg>
  );
}

// ---------------------------------------------------------------------------
// 6. Index-based region access (frame-by-frame)
// ---------------------------------------------------------------------------

const BLOCKS = 24;
const REGIONS = [
  { start: 3, len: 4, label: 'EGFR · chr7' },
  { start: 12, len: 2, label: 'TP53 · chr17' },
  { start: 17, len: 3, label: 'BRCA1 · chr17' },
];

export function IndexAnim() {
  const { frameRef, active } = useFrameMotion();
  const tick = useTicker(REGIONS.length * 3, 760, 4, active);
  const region = REGIONS[Math.floor(tick / 3)];
  const phase = tick % 3;
  const blockX = (block: number) => 40 + block * 20;
  const inRegion = (block: number) => block >= region.start && block < region.start + region.len;
  return (
    <AnimSvg
      frameRef={frameRef}
      active={active}
      viewBox="0 0 560 230"
      title="Using an index to read only one region"
      description="A sorted BAM file is drawn as a row of blocks, with a small index file beside it. For each gene in turn, the index points straight to the blocks that cover it, only those blocks light up, and only they are read out. The rest of the file is never touched."
    >
      <DocIcon x={8} y={14} w={28} h={34} />
      <text x={44} y={30} className="mw-label">sample.bam.bai</text>
      <text x={44} y={43} className="mw-small">index: where each region lives</text>
      <path
        d={`M22,52 C 22,70 ${blockX(region.start) + 10},62 ${blockX(region.start) + 10},76`}
        className="mw-wire-dashed mw-fade"
        opacity={phase === 0 ? 1 : 0.35}
      />
      <g className="mw-move" style={{ transform: `translate(${blockX(region.start) + 10}px, 0px)` }}>
        <path d="M-6,78 L6,78 L0,86 Z" className="mw-navy-fill" />
      </g>
      {Array.from({ length: BLOCKS }, (_, block) => (
        <rect key={block} x={blockX(block)} y={92} width={17} height={26} rx={3} className={cn('mw-move', inRegion(block) && phase > 0 ? 'mw-teal-fill' : 'mw-muted-fill')} />
      ))}
      <text x={40} y={134} className="mw-small">sample.bam (sorted, block-compressed)</text>
      <text x={blockX(region.start)} y={150} className="mw-strong-text">{region.label}</text>
      {Array.from({ length: region.len }, (_, offset) => (
        <rect
          key={`${region.label}-${offset}`}
          x={blockX(region.start + offset)}
          y={92}
          width={17}
          height={26}
          rx={3}
          className="mw-teal-fill mw-move"
          style={{ transform: `translateY(${phase === 2 ? 84 : 0}px)`, opacity: phase === 2 ? 1 : 0 }}
        />
      ))}
      <text x={520} y={30} textAnchor="end" className="mw-label">
        read {region.len} of {BLOCKS} blocks
      </text>
    </AnimSvg>
  );
}

// ---------------------------------------------------------------------------
// 7. Browser: sliced input, sealed module, no network
// ---------------------------------------------------------------------------

export function SandboxAnim() {
  return (
    <AnimFrame
      viewBox="0 0 560 260"
      title="A local file streamed through a sealed WebAssembly module"
      description="Inside a browser tab on your own computer, a large local file is read in thin slices and pushed into a WebAssembly module that has no connection to the internet. Results flow out to the page or, optionally, straight to a file on your disk."
    >
      <g className="mw-cloud">
        <circle cx={272} cy={22} r={11} />
        <circle cx={288} cy={16} r={14} />
        <circle cx={305} cy={24} r={10} />
        <rect x={262} y={22} width={52} height={12} rx={6} />
      </g>
      <text x={330} y={24} className="mw-small">internet</text>
      <line x1={288} x2={288} y1={40} y2={104} className="mw-wire-dashed" opacity={0.5} />
      <circle cx={288} cy={70} r={9} className="mw-x-ring" />
      <path d="M284,66 L292,74 M292,66 L284,74" className="mw-x-stroke" />
      <text x={302} y={74} className="mw-small">no network access</text>

      <rect x={8} y={52} width={544} height={200} rx={14} className="mw-region" />
      <text x={22} y={72} className="mw-small">your computer · browser tab</text>

      <DocIcon x={28} y={110} w={50} h={64} label="reads.bam" sub="large, local" />
      {[0, 1, 2, 3, 4, 5].map((n) => (
        <Packet key={n} path="M84,142 H222" dur={2.4} begin={-n * 0.4} w={5} h={24} rx={1.5} />
      ))}
      <text x={150} y={120} textAnchor="middle" className="mw-small">read in slices</text>

      <rect x={222} y={104} width={132} height={78} rx={10} className="mw-node-soft" />
      <rect x={281} y={116} width={14} height={11} rx={2} className="mw-navy-fill" />
      <path d="M284,116 V112 a4,4 0 0 1 8,0 V116" className="mw-navy-stroke" />
      <text x={288} y={146} textAnchor="middle" className="mw-label">WebAssembly</text>
      <text x={288} y={160} textAnchor="middle" className="mw-small">0 imports</text>

      {[0, 1, 2].map((n) => (
        <Packet key={n} path="M354,142 H452" dur={2.4} begin={-n * 0.8} w={8} h={8} rx={4} />
      ))}
      <path d="M458,126 a24,7 0 0 1 48,0 v34 a24,7 0 0 1 -48,0 Z" className="mw-node" />
      <path d="M458,126 a24,7 0 0 0 48,0" className="mw-wire" />
      <text x={482} y={186} textAnchor="middle" className="mw-label">results</text>
      <text x={482} y={199} textAnchor="middle" className="mw-small">optional: to disk</text>
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// 8. Compiled recipes and the fusion preview: unpack once
// ---------------------------------------------------------------------------

function morphTimes(stations: Array<[number, number]>, from: number, to: number, settle = 0.024) {
  const span = to - from;
  const times: number[] = [0];
  const parsed: boolean[] = [false];
  for (const [enter, leave] of stations) {
    const a = (enter - from) / span;
    const b = (leave - from) / span;
    times.push(a, a + settle, b - settle, b);
    parsed.push(false, true, true, false);
  }
  times.push(1);
  parsed.push(false);
  return { keyTimes: times.map((t) => t.toFixed(3)).join(';'), parsed };
}

/** SMIL cannot interpolate CSS variables, so the packet colours are literal approximations of --mw-navy and --mw-teal. */
const SMIL_NAVY = '#283a5e';
const SMIL_TEAL = '#2b9a9c';

function MorphPacket({ path, dur, begin, stations, from, to }: { path: string; dur: number; begin: number; stations: Array<[number, number]>; from: number; to: number }) {
  const { keyTimes, parsed } = useMemo(() => morphTimes(stations, from, to), [stations, from, to]);
  const pick = (wrapped: number, open: number) => parsed.map((p) => (p ? open : wrapped)).join(';');
  const timing = { dur: `${dur}s`, begin: `${begin}s`, repeatCount: 'indefinite', keyTimes } as const;
  return (
    <rect x={-11} y={-6} width={22} height={12} rx={2} fill={SMIL_NAVY}>
      <animateMotion path={path} dur={`${dur}s`} begin={`${begin}s`} repeatCount="indefinite" />
      <animate attributeName="width" values={pick(22, 12)} {...timing} />
      <animate attributeName="x" values={pick(-11, -6)} {...timing} />
      <animate attributeName="rx" values={pick(2, 6)} {...timing} />
      <animate attributeName="fill" values={parsed.map((p) => (p ? SMIL_TEAL : SMIL_NAVY)).join(';')} {...timing} />
    </rect>
  );
}

export function FusionAnim() {
  const stations: Array<[number, number]> = [
    [130, 210],
    [250, 330],
    [370, 450],
  ];
  const fused: Array<[number, number]> = [[130, 450]];
  const labels = ['normalize', 'filter', 'stats'];
  return (
    <AnimFrame
      viewBox="0 0 560 260"
      title="Unpacking and repacking at every step, versus unpacking once"
      description="Top: a variant record is unpacked from text, checked, and packed back into text at each of three steps. Bottom, the opt-in fusion preview: the record is unpacked once, all three checks look at the unpacked record, and it is packed only at the end. Dark rectangles are packed text; teal circles are unpacked records."
    >
      <text x={0} y={16} className="mw-label">Separate steps: unpack and repack at every step</text>
      <DocIcon x={24} y={60} w={30} h={38} label="variants.vcf" />
      <line x1={60} x2={498} y1={80} y2={80} className="mw-wire" />
      {stations.map(([enter], index) => (
        <g key={labels[index]}>
          <rect x={enter} y={50} width={80} height={44} rx={7} className="mw-node-ghost" />
          <text x={enter + 40} y={66} textAnchor="middle" className="mw-label">{labels[index]}</text>
          <text x={enter + 40} y={110} textAnchor="middle" className="mw-warn-text mw-small">unpack · repack</text>
        </g>
      ))}
      {[0, 1, 2].map((n) => (
        <MorphPacket key={n} path="M66,80 H490" dur={6} begin={-n * 2} stations={stations} from={66} to={490} />
      ))}
      <DocIcon x={500} y={62} w={28} h={34} />

      <text x={0} y={146} className="mw-label">Fused preview: unpack once</text>
      <DocIcon x={24} y={180} w={30} h={38} label="variants.vcf" />
      <line x1={60} x2={498} y1={202} y2={202} className="mw-wire" />
      <rect x={130} y={178} width={320} height={48} rx={8} className="mw-node-ghost" />
      {labels.map((label, index) => (
        <g key={label}>
          {index > 0 ? <line x1={130 + index * 106.7} x2={130 + index * 106.7} y1={184} y2={220} className="mw-wire-dashed" opacity={0.35} /> : null}
          <text x={130 + index * 106.7 + 53} y={194} textAnchor="middle" className="mw-label">{label}</text>
        </g>
      ))}
      <text x={290} y={240} textAnchor="middle" className="mw-strong-text mw-small">one fused step · unpack once, repack once</text>
      {[0, 1, 2].map((n) => (
        <MorphPacket key={n} path="M66,210 H490" dur={6} begin={-n * 2} stations={fused} from={66} to={490} />
      ))}
      <DocIcon x={500} y={184} w={28} h={34} />
    </AnimFrame>
  );
}

// ---------------------------------------------------------------------------
// Evidence: receipts do not depend on thread count (frame-by-frame)
// ---------------------------------------------------------------------------

const RECEIPT_SETTINGS = [
  { label: '1', dots: 1 },
  { label: '2', dots: 2 },
  { label: '4', dots: 4 },
  { label: 'auto', dots: 4 },
];

export function ReceiptAnim() {
  const { frameRef, active } = useFrameMotion();
  const tick = useTicker(RECEIPT_SETTINGS.length * 3, 820, 2, active);
  const setting = RECEIPT_SETTINGS[Math.floor(tick / 3)];
  const phase = tick % 3;
  const rows = [
    { y: 40, title: 'input', value: 'sample.fastq' },
    { y: 96, title: 'tool + version', value: 'seq-stats 1.0.0' },
    { y: 152, title: 'scientific settings', value: 'as resolved' },
  ];
  return (
    <AnimSvg
      frameRef={frameRef}
      active={active}
      viewBox="0 0 560 220"
      title="A receipt fingerprints what matters and ignores how it was run"
      description="Fingerprints of the input, the tool version and the scientific settings feed into a run. The run is repeated with one, two, four and automatic thread counts. Each time, the output fingerprint on the receipt is identical, because execution settings such as thread count are not part of the scientific result."
    >
      {rows.map((row) => (
        <g key={row.title}>
          <text x={0} y={row.y - 8} className="mw-small">{row.title}</text>
          <rect x={0} y={row.y} width={190} height={30} rx={6} className="mw-node" />
          <text x={10} y={row.y + 19} className="mw-label">{row.value}</text>
          <Fingerprint x={124} y={row.y + 8} seed={row.title} h={14} />
          <line x1={190} x2={232} y1={row.y + 15} y2={110} className="mw-wire" />
        </g>
      ))}
      <rect x={232} y={78} width={112} height={64} rx={10} className="mw-node-soft" />
      <text x={288} y={100} textAnchor="middle" className="mw-label">run</text>
      <text x={288} y={114} textAnchor="middle" className="mw-small">threads: {setting.label}</text>
      {Array.from({ length: setting.dots }, (_, dot) => (
        <circle key={dot} cx={288 - (setting.dots - 1) * 7 + dot * 14} cy={128} r={4} className={cn('mw-move', phase === 0 ? 'mw-teal-fill' : 'mw-muted-fill')} />
      ))}
      <line x1={344} x2={378} y1={110} y2={110} className="mw-wire" />
      <rect x={378} y={52} width={174} height={116} rx={10} className={cn('mw-move', phase >= 1 ? 'mw-node' : 'mw-node-ghost')} />
      <text x={392} y={74} className="mw-label">receipt</text>
      <text x={392} y={98} className="mw-small">output fingerprint</text>
      <Fingerprint x={392} y={106} seed="output" h={18} />
      <text x={392} y={152} className={cn('mw-fade', 'mw-ok-text')} opacity={phase === 2 ? 1 : 0}>
        identical ✓
      </text>
      <text x={280} y={208} textAnchor="middle" className="mw-small">
        No timestamps, host names, file paths or thread counts go into the receipt.
      </text>
    </AnimSvg>
  );
}
