import { useId, useState } from 'react';
import type { ModuleSize } from './stats.ts';

const W = 720;
const H = 196;
const LEFT = 58;
const RIGHT = 4;
const TOP = 26;
const BOTTOM = 20;

/** Column chart of every browser module's size, smallest first, straight from the sealed snapshot. */
export function ModuleSizeChart({ sizes }: { sizes: ModuleSize[] }) {
  const id = useId();
  const [hover, setHover] = useState<number | null>(null);
  const kib = sizes.map((size) => size.bytes / 1024);
  const max = Math.max(100, Math.ceil(Math.max(...kib) / 100) * 100);
  const ticks = Array.from({ length: max / 100 + 1 }, (_, i) => i * 100);
  const plotW = W - LEFT - RIGHT;
  const plotH = H - TOP - BOTTOM;
  const band = plotW / sizes.length;
  const barW = Math.max(2, Math.min(12, band - 4));
  const y = (value: number) => TOP + plotH - (value / max) * plotH;

  return (
    <svg
      viewBox={`0 0 ${W} ${H}`}
      role="img"
      aria-labelledby={`${id}-t`}
      className="mw-chart mw-svg h-auto w-full"
      data-hover={hover === null ? 'false' : 'true'}
      onMouseLeave={() => setHover(null)}
    >
      <title id={`${id}-t`}>
        {`Browser module size for each of ${sizes.length} tools, from ${Math.round(kib[0])} KiB (${sizes[0].id}) to ${Math.round(kib[kib.length - 1])} KiB (${sizes[sizes.length - 1].id}).`}
      </title>
      {ticks.map((tick) => (
        <g key={tick}>
          <line x1={LEFT} x2={W - RIGHT} y1={y(tick)} y2={y(tick)} className={tick === 0 ? 'mw-axis' : 'mw-grid'} />
          <text x={LEFT - 8} y={y(tick) + 3.5} textAnchor="end">
            {tick === max ? `${tick} KiB` : tick}
          </text>
        </g>
      ))}
      {sizes.map((size, i) => {
        const cx = LEFT + band * i + band / 2;
        const top = y(kib[i]);
        return (
          <g key={size.id}>
            <rect x={cx - barW / 2} y={top} width={barW} height={y(0) - top} rx={1} className={i === hover ? 'mw-bar mw-bar-hover' : 'mw-bar'} />
            <rect
              x={LEFT + band * i}
              y={TOP}
              width={band}
              height={plotH}
              fill="transparent"
              onMouseEnter={() => setHover(i)}
              aria-hidden="true"
            />
          </g>
        );
      })}
      {hover === null ? (
        <text x={W - RIGHT} y={y(kib[kib.length - 1]) - 8} textAnchor="end" className="mw-chart-value" pointerEvents="none">
          {`${Math.round(kib[kib.length - 1])} KiB`}
        </text>
      ) : (
        <text x={LEFT} y={10} className="mw-chart-value" pointerEvents="none">
          {`${sizes[hover].id} · ${Math.round(kib[hover])} KiB`}
        </text>
      )}
      <text x={LEFT} y={H - 4}>{`${sizes[0].id} · ${Math.round(kib[0])} KiB`}</text>
      <text x={W - RIGHT} y={H - 4} textAnchor="end">
        {sizes[sizes.length - 1].id}
      </text>
    </svg>
  );
}
