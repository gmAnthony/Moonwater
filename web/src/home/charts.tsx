import { useId, useState } from 'react';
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

      <line x1={x(overall)} x2={x(overall)} y1={TOP - 8} y2={plotBottom} className="mw-median" />
      <text x={x(overall)} y={TOP - 13} textAnchor="middle">{`median ${Math.round(overall)}`}</text>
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
            {group.tools.length > 1 ? <line x1={x(lo)} x2={x(hi)} y1={cy} y2={cy} className="mw-span" /> : null}
            {group.tools.map((tool) => {
              const tx = x(kibOf(tool.bytes));
              return (
                <g key={tool.id} onMouseEnter={() => setHover(tool.id)}>
                  <rect x={tx - 4} y={cy - ROW_H / 2} width={8} height={ROW_H} fill="transparent" />
                  <line x1={tx} x2={tx} y1={cy - TICK_H / 2} y2={cy + TICK_H / 2} className={hover === tool.id ? 'mw-tick mw-tick-hover' : 'mw-tick'} />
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
