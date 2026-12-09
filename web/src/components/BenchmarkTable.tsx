import { useState } from 'react';
import { ChevronRight } from 'lucide-react';
import {
  formatBinaryBytes,
  formatDecimalBytes,
  formatSeconds,
  formatThroughput,
  type MeasuredBenchmark,
} from '../catalog/benchmark-format.ts';
import { cn } from '../lib/utils.ts';
import {
  BENCHMARK_TARGET_LABEL,
  buildBenchmarkTableModel,
  uniqueStrings,
  type BenchmarkMachineGroup,
  type BenchmarkRowModel,
} from './benchmark-table-model.ts';
import { Button } from './ui/button.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './ui/table.tsx';

/** One row per measured benchmark; grouped separately by machine when multiple machines exist. */
export function BenchmarkTable({ records }: { records: MeasuredBenchmark[] }) {
  const model = buildBenchmarkTableModel(records);

  if (!model.multiMachine && model.groups.length === 1) {
    return <MachineBenchmarkSection group={model.groups[0]} showMachineHeading={false} />;
  }

  return (
    <div className="space-y-6">
      <p className="text-xs leading-5 text-muted-foreground">
        Measurements from {model.groups.length} different machines are shown in separate tables and should not be compared directly across hardware.
      </p>
      {model.groups.map((group) => (
        <MachineBenchmarkSection key={group.machine} group={group} showMachineHeading />
      ))}
    </div>
  );
}

function MachineBenchmarkSection({
  group,
  showMachineHeading,
}: {
  group: BenchmarkMachineGroup;
  showMachineHeading: boolean;
}) {
  const [open, setOpen] = useState(false);

  return (
    <section className="space-y-3">
      {showMachineHeading ? (
        <div className="space-y-0.5">
          <h3 className="text-sm font-medium text-foreground">{group.shortMachine}</h3>
          {group.machine !== group.shortMachine ? (
            <p className="text-xs text-muted-foreground">{group.machine}</p>
          ) : null}
        </div>
      ) : null}
      <div className="rounded-lg border">
        <Table>
          <caption className="sr-only">
            {showMachineHeading ? `Measured benchmarks on ${group.shortMachine}` : 'Measured benchmarks'}
          </caption>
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
            {group.rows.map((row) => {
              const item = row.record;
              const m = item.metrics;
              return (
                <TableRow key={item.id}>
                  <TableCell>
                    <p>{m.case}</p>
                    <p className="text-xs text-muted-foreground">{row.subtitle}</p>
                  </TableCell>
                  <TableCell>
                    <p className="font-mono text-[0.8125rem]">{formatDecimalBytes(m.inputBytes)}</p>
                    <p className="text-xs text-muted-foreground">
                      {m.inputRecords.toLocaleString('en-US')} {m.inputRecords === 1 ? 'record' : 'records'}
                    </p>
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
        {group.setupSummary}. Peak memory is process RSS for the native CLI and linear memory for WASM. Browser times include copying data in and out.
        {group.anyPrefixOnly ? ' Throughput is n/a where the tool reads only the start of its input.' : ''}
      </p>
      <Collapsible open={open} onOpenChange={setOpen}>
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" size="sm" className="-ml-3 text-muted-foreground">
            <ChevronRight className={cn('transition-transform', open && 'rotate-90')} /> How this was measured
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent>
          <MeasurementDetails rows={group.rows} showThreadInRow={group.hasMixedThreads} />
        </CollapsibleContent>
      </Collapsible>
    </section>
  );
}

function MeasurementDetails({
  rows,
  showThreadInRow,
}: {
  rows: BenchmarkRowModel[];
  showThreadInRow: boolean;
}) {
  const groups = (['native', 'wasm'] as const)
    .map((target) => ({ target, items: rows.filter((row) => row.record.metrics.target === target) }))
    .filter((group) => group.items.length > 0);
  return (
    <div className="mt-2 space-y-5 text-sm">
      {groups.map(({ target, items }) => {
        const shared: [string, string[]][] = [
          ['Machine', uniqueStrings(items.map((row) => row.record.machine))],
          ['Threads', uniqueStrings(items.map((row) => row.record.threads))],
          ['Build', uniqueStrings(items.map((row) => row.record.buildSettings))],
          ['Method', uniqueStrings(items.map((row) => row.record.method))],
          ['Repetitions', uniqueStrings(items.map((row) => row.record.repetitions))],
          ['Recorded', uniqueStrings(items.map((row) => (row.record.note ?? '').replace(/^Recorded /, '')).filter(Boolean))],
        ];
        return (
          <section key={target} className="space-y-2">
            <h4 className="text-xs font-medium text-muted-foreground">{BENCHMARK_TARGET_LABEL[target]}</h4>
            <dl className="grid gap-x-6 gap-y-1.5 sm:grid-cols-[7rem_1fr]">
              {shared.filter(([, values]) => values.length > 0).map(([label, values]) => (
                <div key={label} className="contents">
                  <dt className="text-muted-foreground">{label}</dt>
                  <dd className="break-words">{values.join('; ')}</dd>
                </div>
              ))}
            </dl>
            <ul className="space-y-1 pt-1">
              {items.map((row) => {
                const item = row.record;
                return (
                  <li key={item.id} className="text-xs leading-5 text-muted-foreground">
                    <span className="text-foreground">
                      {item.metrics.case}
                      {showThreadInRow ? ` (${row.threadLabel})` : ''}:
                    </span>{' '}
                    {item.variability}; artifact {formatBinaryBytes(item.metrics.artifactBytes)}
                  </li>
                );
              })}
            </ul>
          </section>
        );
      })}
    </div>
  );
}
