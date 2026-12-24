import { useId, useState } from 'react';
import type { DataFlowMemoryClass } from '../catalog/types.ts';
import { cn } from '../lib/utils.ts';
import type { MemoryPoint, SpeedRatio } from './perf.ts';
import { stagger } from './motion-context.ts';
import { groupByDomain, median, type ModuleSize } from './stats.ts';

const W = 720;
const LABEL_W = 92;
const SUMMARY_W = 132;
const ROW_H = 26;
const TOP = 30;
const AXIS_H = 22;
const TICK_H = 12;

const kibOf = (bytes: number) => bytes / 1024;

/**
 * Strip plot: one row per domain, one tick per tool on a shared KiB axis. It
 * shows the spread and where each family sits; hovering a tick names the tool.
 */
export function ModuleSizeChart({ sizes }: { sizes: ModuleSize[] }) {
  const id = useId();
  const [hover, setHover] = useState<string | null>(null);
  const groups = groupByDomain(sizes);
  const all = sizes.map((size) => kibOf(size.bytes));
  const max = Math.max(100, Math.ceil(Math.max(...all) / 100) * 100);
  const overall = median(all);
  const plotL = LABEL_W;
  const plotR = W - SUMMARY_W;
  const x = (kib: number) => plotL + (kib / max) * (plotR - plotL);
  const plotBottom = TOP + groups.length * ROW_H;
  const H = plotBottom + AXIS_H;
  const ticks = Array.from({ length: max / 100 + 1 }, (_, i) => i * 100);
  const hovered = hover ? sizes.find((size) => size.id === hover) : undefined;
  const hoveredX = hovered ? x(kibOf(hovered.bytes)) : 0;

  return (
    <svg viewBox={`0 0 ${W} ${H}`} role="img" aria-labelledby={`${id}-t`} className="mw-chart mw-svg h-auto w-full" onMouseLeave={() => setHover(null)}>
      <title id={`${id}-t`}>
        {`Browser module size of ${sizes.length} tools grouped by domain. Median ${Math.round(overall)} KiB, range ${Math.round(Math.min(...all))} to ${Math.round(Math.max(...all))} KiB.`}
      </title>

      {ticks.map((tick) => (
        <g key={tick}>
          <line x1={x(tick)} x2={x(tick)} y1={TOP - 4} y2={plotBottom} className="mw-grid" />
          <text x={x(tick)} y={plotBottom + 15} textAnchor="middle">
            {tick === max ? `${tick} KiB` : tick}
          </text>
        </g>
      ))}

      <g className="mw-fade" style={stagger(1)}>
        <line x1={x(overall)} x2={x(overall)} y1={TOP - 8} y2={plotBottom} className="mw-median" />
        <text x={x(overall)} y={TOP - 13} textAnchor="middle">{`median ${Math.round(overall)}`}</text>
      </g>
      <text x={plotR + 16} y={TOP - 13} className="mw-chart-head">tools · range (KiB)</text>

      {groups.map((group, row) => {
        const cy = TOP + row * ROW_H + ROW_H / 2;
        const kibs = group.tools.map((tool) => kibOf(tool.bytes));
        const lo = Math.min(...kibs);
        const hi = Math.max(...kibs);
        return (
          <g key={group.domain}>
            <line x1={0} x2={W} y1={cy + ROW_H / 2} y2={cy + ROW_H / 2} className="mw-row-rule" />
            <text x={0} y={cy + 3.5} className="mw-chart-value">{group.label}</text>
            {group.tools.length > 1 ? <line x1={x(lo)} x2={x(hi)} y1={cy} y2={cy} className="mw-span mw-draw" style={stagger(lo / max)} /> : null}
            {group.tools.map((tool) => {
              const tx = x(kibOf(tool.bytes));
              return (
                <g key={tool.id} onMouseEnter={() => setHover(tool.id)}>
                  <rect x={tx - 4} y={cy - ROW_H / 2} width={8} height={ROW_H} fill="transparent" />
                  <line
                    x1={tx}
                    x2={tx}
                    y1={cy - TICK_H / 2}
                    y2={cy + TICK_H / 2}
                    className={cn('mw-tick mw-grow', hover === tool.id && 'mw-tick-hover')}
                    style={stagger(kibOf(tool.bytes) / max + row * 0.03)}
                  />
                </g>
              );
            })}
            <text x={plotR + 16} y={cy + 3.5}>
              <tspan className="mw-chart-value">{group.tools.length}</tspan>
              {`  ${Math.round(lo)}${group.tools.length > 1 ? `–${Math.round(hi)}` : ''}`}
            </text>
          </g>
        );
      })}

      {hovered ? (
        <text
          x={hoveredX}
          y={TOP + groups.findIndex((group) => group.domain === hovered.domain) * ROW_H + 1}
          textAnchor={hoveredX > plotR - 70 ? 'end' : hoveredX < plotL + 70 ? 'start' : 'middle'}
          className="mw-chart-value mw-halo"
          pointerEvents="none"
        >
          {`${hovered.id} · ${Math.round(kibOf(hovered.bytes))} KiB`}
        </text>
      ) : null}
    </svg>
  );
}

const MIB = 1024 * 1024;

/** Mark per declared memory class: filled ink, ink ring, grey. */
const CLASS_MARK: Record<DataFlowMemoryClass, string> = {
  'O(1)-streaming': 'mw-dot-stream',
  'O(targets)-bounded-state': 'mw-dot-bounded',
  'full-reference-or-sort': 'mw-dot-full',
};

/** Legend items sit in one row above the plot; offsets from the right edge, in chart units. */
const LEGEND_X = [528, 354, 186];

const LEGEND: Array<[DataFlowMemoryClass, string]> = [
  ['O(1)-streaming', 'streams: constant memory'],
  ['O(targets)-bounded-state', 'grows with a target set'],
  ['full-reference-or-sort', 'holds a reference or sorts'],
];

/**
 * Peak memory against input size, both log scale, from the native benchmark
 * records. The diagonal is what holding the whole input in memory would cost,
 * so distance below it is memory not spent.
 */
export function MemoryScatter({ points }: { points: MemoryPoint[] }) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const W2 = 720;
  const H2 = 356;
  const L = 52;
  const R = 16;
  const T = 32;
  const B = 40;
  // The page keeps inputs of 1 MB and up, which starts just under 1 MiB.
  const xMin = 0.5;
  const xMax = 100;
  const yMin = 1;
  const yMax = 400;
  const lx = (v: number) => L + ((Math.log10(v) - Math.log10(xMin)) / (Math.log10(xMax) - Math.log10(xMin))) * (W2 - L - R);
  const ly = (v: number) => H2 - B - ((Math.log10(v) - Math.log10(yMin)) / (Math.log10(yMax) - Math.log10(yMin))) * (H2 - T - B);
  const xTicks = [1, 10, 100];
  const yTicks = [1, 10, 100];
  const best = points.reduce((a, b) => (b.inputBytes / b.peakBytes > a.inputBytes / a.peakBytes ? b : a), points[0]);
  const shown = hover === null ? best : points[hover];
  const diagAngle = ((Math.atan2(ly(yMin) - ly(xMax), lx(xMax) - lx(yMin)) * 180) / Math.PI).toFixed(1);
  const xPos = (v: number) => (Math.log10(v) - Math.log10(xMin)) / (Math.log10(xMax) - Math.log10(xMin));
  const sx = lx(shown.inputBytes / MIB);
  const sy = ly(shown.peakBytes / MIB);

  return (
    <svg viewBox={`0 0 ${W2} ${H2}`} role="img" aria-labelledby={`${id}-t`} className="mw-chart mw-svg h-auto w-full" onMouseLeave={() => setHover(null)}>
      <title id={`${id}-t`}>
        {`Peak memory against input size for ${points.length} native workloads. ${best.tool} processed ${(best.inputBytes / MIB).toFixed(0)} MiB in ${(best.peakBytes / MIB).toFixed(1)} MiB of memory.`}
      </title>
      {xTicks.map((t) => (
        <g key={`x${t}`}>
          <line x1={lx(t)} x2={lx(t)} y1={T} y2={H2 - B} className="mw-grid" />
          <text x={lx(t)} y={H2 - B + 16} textAnchor={t === xMax ? 'end' : 'middle'}>{t === xMax ? `${t} MiB` : t}</text>
        </g>
      ))}
      {yTicks.map((t) => (
        <g key={`y${t}`}>
          <line x1={L} x2={W2 - R} y1={ly(t)} y2={ly(t)} className="mw-grid" />
          <text x={L - 8} y={ly(t) + 3.5} textAnchor="end">{t === 100 ? `${t} MiB` : t}</text>
        </g>
      ))}
      <line x1={L} x2={W2 - R} y1={H2 - B} y2={H2 - B} className="mw-axis" />
      <text x={(L + W2 - R) / 2} y={H2 - 6} textAnchor="middle">input size</text>
      <text x={L} y={T - 4}>peak memory (RSS)</text>

      <line x1={lx(yMin)} y1={ly(yMin)} x2={lx(xMax)} y2={ly(xMax)} className="mw-median mw-draw" style={stagger(0, 0, 0)} />
      <g className="mw-fade" style={stagger(0.4)}>
        <text x={lx(2.2)} y={ly(2.2) - 8} textAnchor="middle" transform={`rotate(-${diagAngle} ${lx(2.2)} ${ly(2.2) - 8})`}>memory = input size</text>
      </g>

      {points.map((p, i) => (
        <circle
          key={`${p.tool}-${p.case}`}
          cx={lx(p.inputBytes / MIB)}
          cy={ly(Math.max(yMin, p.peakBytes / MIB))}
          r={i === hover ? 5 : 3.5}
          className={cn('mw-dot mw-pop', CLASS_MARK[p.memoryClass ?? 'full-reference-or-sort'], i === hover && 'mw-dot-hover')}
          style={stagger(xPos(p.inputBytes / MIB), 900, 250)}
          onMouseEnter={() => setHover(i)}
        />
      ))}
      <circle cx={sx} cy={sy} r={8} className="mw-ring mw-fade" style={stagger(1, 0, 1250)} pointerEvents="none" />

      <g transform={`translate(${L + 14} ${T + 18})`} pointerEvents="none" className="mw-fade" style={stagger(1, 0, 1250)}>
        <text className="mw-chart-value">{shown.tool}</text>
        <text y={15}>{shown.case}</text>
        <text y={30}>{`${(shown.inputBytes / MIB).toFixed(1)} MiB in · ${(shown.peakBytes / MIB).toFixed(1)} MiB peak`}</text>
      </g>

      <g pointerEvents="none">
        {LEGEND.map(([key, label], i) => {
          const lxPos = W2 - R - LEGEND_X[i];
          return (
            <g key={key} transform={`translate(${lxPos} ${T - 4})`}>
              <circle cx={4} cy={-3.5} r={3.5} className={cn('mw-dot', CLASS_MARK[key])} />
              <text x={13}>{label}</text>
            </g>
          );
        })}
      </g>
    </svg>
  );
}

/** Browser-engine throughput as a share of native throughput, one tick per workload. */
export function SpeedStrip({ ratios, medianRatio }: { ratios: SpeedRatio[]; medianRatio: number }) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const W3 = 720;
  const H3 = 96;
  const L = 8;
  const R = 8;
  const cy = 44;
  const max = Math.max(1.5, Math.ceil(Math.max(...ratios.map((r) => r.ratio)) * 4) / 4);
  const x = (v: number) => L + (v / max) * (W3 - L - R);
  const ticks = Array.from({ length: Math.round(max / 0.25) + 1 }, (_, i) => i * 0.25);
  const shown = hover === null ? undefined : ratios[hover];

  return (
    <svg viewBox={`0 0 ${W3} ${H3}`} role="img" aria-labelledby={`${id}-t`} className="mw-chart mw-svg h-auto w-full" onMouseLeave={() => setHover(null)}>
      <title id={`${id}-t`}>{`Browser throughput as a share of native for ${ratios.length} workloads; median ${Math.round(medianRatio * 100)}%.`}</title>
      {ticks.map((t) => (
        <g key={t}>
          <line x1={x(t)} x2={x(t)} y1={cy - 18} y2={cy + 18} className="mw-grid" />
          {t % 0.5 === 0 ? (
            <text x={x(t)} y={cy + 34} textAnchor={t === 0 ? 'start' : t === max ? 'end' : 'middle'}>{`${Math.round(t * 100)}%`}</text>
          ) : null}
        </g>
      ))}
      <line x1={x(1)} x2={x(1)} y1={cy - 22} y2={cy + 22} className="mw-axis" />
      <text x={x(1) + 6} y={cy - 12}>native</text>
      <line x1={x(medianRatio)} x2={x(medianRatio)} y1={cy - 22} y2={cy + 22} className="mw-median mw-fade" style={stagger(1)} />
      {ratios.map((r, i) => (
        <g key={`${r.tool}-${r.case}`} onMouseEnter={() => setHover(i)}>
          <rect x={x(r.ratio) - 3} y={cy - 14} width={6} height={28} fill="transparent" />
          <line x1={x(r.ratio)} x2={x(r.ratio)} y1={cy - 9} y2={cy + 9} className={cn('mw-tick mw-grow', i === hover && 'mw-tick-hover')} style={stagger(r.ratio / max)} />
        </g>
      ))}
      <text
        x={shown ? x(shown.ratio) : x(medianRatio)}
        y={cy - 27}
        textAnchor="middle"
        className={cn('mw-chart-value mw-halo', !shown && 'mw-fade')}
        style={shown ? undefined : stagger(1)}
        pointerEvents="none"
      >
        {shown ? `${shown.tool}, ${shown.case} · ${Math.round(shown.ratio * 100)}%` : `median ${Math.round(medianRatio * 100)}%`}
      </text>
    </svg>
  );
}
