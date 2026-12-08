import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import { formatBinaryBytes, formatDecimalBytes, formatSeconds, formatThroughput, type MeasuredBenchmark } from '../catalog/benchmark-format.ts';
import type { BenchmarkMetrics } from '../catalog/types.ts';
import { cn } from '../lib/utils.ts';
import { Button } from './ui/button.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './ui/table.tsx';

const TARGET_LABEL: Record<BenchmarkMetrics['target'], string> = {
  native: 'Native CLI',
  wasm: 'Browser (WASM)',
};

/** One row per measured benchmark; shared setup stated once; details collapsed. */
export function BenchmarkTable({ records }: { records: MeasuredBenchmark[] }) {
  const [open, setOpen] = useState(false);
  const rows = [...records].sort((a, b) => Number(a.metrics.target === 'wasm') - Number(b.metrics.target === 'wasm'));
  const anyPrefixOnly = rows.some((item) => item.metrics.throughputBytesPerSecond === undefined);
  const machines = unique(rows.map((item) => item.machine));
  const runs = unique(rows.map((item) => String(item.metrics.runs)));
  const setup = [
    machines.length === 1 ? machines[0].split(',')[0].replace(/\s*\(.*$/, '') : `${machines.length} machines`,
    'single-threaded',
    runs.length === 1 ? `median of ${runs[0]} runs` : 'median of repeated runs',
  ].join(' · ');

  return (
    <div className="space-y-3">
      <div className="rounded-lg border">
        <Table>
          <caption className="sr-only">Measured benchmarks</caption>
          <TableHeader>
            <TableRow className="hover:bg-transparent">
              <TableHead scope="col">Workload</TableHead>
              <TableHead scope="col">Input</TableHead>
              <TableHead scope="col" className="text-right">Median time</TableHead>
              <TableHead scope="col" className="text-right">Throughput</TableHead>
              <TableHead scope="col" className="text-right">Peak memory</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((item) => {
              const m = item.metrics;
              return (
                <TableRow key={item.id}>
                  <TableCell>
                    <p>{m.case}</p>
                    <p className="text-xs text-muted-foreground">{TARGET_LABEL[m.target]}</p>
                  </TableCell>
                  <TableCell>
                    <p className="font-mono text-[0.8125rem]">{formatDecimalBytes(m.inputBytes)}</p>
                    <p className="text-xs text-muted-foreground">{m.inputRecords.toLocaleString('en-US')} {m.inputRecords === 1 ? 'record' : 'records'}</p>
                  </TableCell>
                  <TableCell className="text-right font-mono text-[0.8125rem]">
                    {formatSeconds(m.medianNanoseconds / 1e9)}
                    <p className="text-xs text-muted-foreground">IQR {formatSeconds(m.iqrNanoseconds / 1e9)}</p>
                  </TableCell>
                  <TableCell className={cn('text-right font-mono text-[0.8125rem]', m.throughputBytesPerSecond === undefined && 'text-muted-foreground')}>
                    {formatThroughput(m.throughputBytesPerSecond)}
                  </TableCell>
                  <TableCell className="text-right font-mono text-[0.8125rem]">{formatBinaryBytes(m.peakMemoryBytes)}</TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      </div>
      <p className="text-xs leading-5 text-muted-foreground">
        {setup}. Peak memory is process RSS for the native CLI and linear memory for WASM. Browser times include copying data in and out.
        {anyPrefixOnly ? ' Throughput is n/a where the tool reads only the start of its input.' : ''}
      </p>
      <Collapsible open={open} onOpenChange={setOpen}>
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" size="sm" className="-ml-3 text-muted-foreground">
            <ChevronRight className={cn('transition-transform', open && 'rotate-90')} /> How this was measured
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent>
          <MeasurementDetails rows={rows} />
        </CollapsibleContent>
      </Collapsible>
    </div>
  );
}

function MeasurementDetails({ rows }: { rows: MeasuredBenchmark[] }) {
  const groups = (['native', 'wasm'] as const)
    .map((target) => ({ target, items: rows.filter((item) => item.metrics.target === target) }))
    .filter((group) => group.items.length > 0);
  return (
    <div className="mt-2 space-y-5 text-sm">
      {groups.map(({ target, items }) => {
        const shared: [string, string[]][] = [
          ['Machine', unique(items.map((item) => item.machine))],
          ['Threads', unique(items.map((item) => item.threads))],
          ['Build', unique(items.map((item) => item.buildSettings))],
          ['Method', unique(items.map((item) => item.method))],
          ['Repetitions', unique(items.map((item) => item.repetitions))],
          ['Recorded', unique(items.map((item) => (item.note ?? '').replace(/^Recorded /, '')).filter(Boolean))],
        ];
        return (
          <section key={target} className="space-y-2">
            <h3 className="text-xs font-medium text-muted-foreground">{TARGET_LABEL[target]}</h3>
            <dl className="grid gap-x-6 gap-y-1.5 sm:grid-cols-[7rem_1fr]">
              {shared.filter(([, values]) => values.length > 0).map(([label, values]) => (
                <div key={label} className="contents">
                  <dt className="text-muted-foreground">{label}</dt>
                  <dd className="break-words">{values.join('; ')}</dd>
                </div>
              ))}
            </dl>
            <ul className="space-y-1 pt-1">
              {items.map((item) => (
                <li key={item.id} className="text-xs leading-5 text-muted-foreground">
                  <span className="text-foreground">{item.metrics.case}:</span> {item.variability}; artifact {formatBinaryBytes(item.metrics.artifactBytes)}
                </li>
              ))}
            </ul>
          </section>
        );
      })}
    </div>
  );
}

function unique(values: string[]): string[] {
  return [...new Set(values)];
}
