import { Printer } from 'lucide-react';
import type { QcSummaryModel } from './qc-summary-model.ts';
import { Hash, Mono } from './design.tsx';
import { Badge } from './ui/badge.tsx';
import { Button } from './ui/button.tsx';
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from './ui/card.tsx';
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from './ui/table.tsx';

export function QcSummaryCard({ summary }: { summary: QcSummaryModel }) {
  const inputEntries = Object.entries(summary.inputFilenames).sort(([a], [b]) => a.localeCompare(b));

  return (
    <Card
      data-testid="qc-summary-card"
      className="gap-4 py-5 print:break-inside-avoid print:border-neutral-400 print:bg-white print:text-black print:shadow-none"
    >
      <CardHeader className="flex flex-row flex-wrap items-start justify-between gap-3 px-5">
        <div className="space-y-1">
          <CardTitle className="text-base">{summary.title}</CardTitle>
          <CardDescription className="text-xs print:text-neutral-700">
            Contract-reported fields only — no biological or clinical pass/fail thresholds are applied.
          </CardDescription>
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="print:hidden"
          onClick={() => window.print()}
        >
          <Printer /> Print QC summary
        </Button>
      </CardHeader>

      <CardContent className="space-y-6 px-5">
        {summary.sections.map((section) => (
          <div key={section.id} className="space-y-4">
            {(summary.sections.length > 1 || section.verdict) ? (
              <div className="flex flex-wrap items-center justify-between gap-2 border-b pb-2">
                <div>
                  {summary.sections.length > 1 ? (
                    <h3 className="text-sm font-semibold">{section.title}</h3>
                  ) : null}
                  {section.subtitle ? (
                    <p className="font-mono text-xs text-muted-foreground print:text-neutral-700">
                      {section.subtitle}
                    </p>
                  ) : null}
                </div>
                {section.verdict ? (
                  <Badge variant="outline" className="font-mono text-xs">
                    {section.verdict.label}: {section.verdict.value}
                  </Badge>
                ) : null}
              </div>
            ) : null}

            {section.metrics.length > 0 ? (
              <dl className="grid grid-cols-2 gap-x-4 gap-y-3 sm:grid-cols-3 md:grid-cols-4">
                {section.metrics.map((metric) => (
                  <div key={metric.label} className="rounded-md border bg-muted/20 px-3 py-2 print:border-neutral-300 print:bg-white">
                    <dt className="text-[0.7rem] text-muted-foreground print:text-neutral-700">
                      {metric.label}
                    </dt>
                    <dd className="mt-0.5 break-all font-mono text-sm font-medium text-foreground print:text-black">
                      {metric.value}
                    </dd>
                  </div>
                ))}
              </dl>
            ) : null}

            {section.tables.map((table) => (
              <div key={table.title} className="space-y-1.5">
                <h4 className="text-xs font-medium text-muted-foreground print:text-neutral-700">
                  {table.title}
                </h4>
                <div className="rounded-lg border print:border-neutral-300">
                  <Table>
                    <caption className="sr-only">{table.title}</caption>
                    <TableHeader>
                      <TableRow className="hover:bg-transparent">
                        {table.columns.map((col) => (
                          <TableHead key={col} className="text-xs print:text-black">{col}</TableHead>
                        ))}
                      </TableRow>
                    </TableHeader>
                    <TableBody>
                      {table.rows.map((row, rowIdx) => (
                        <TableRow key={`${table.title}-${rowIdx}`}>
                          {row.map((cell, cellIdx) => (
                            <TableCell
                              key={`${table.title}-${rowIdx}-${cellIdx}`}
                              className="font-mono text-xs print:text-black"
                            >
                              {cell}
                            </TableCell>
                          ))}
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                </div>
                {table.truncatedNote ? (
                  <p className="text-[0.7rem] text-muted-foreground print:text-neutral-700">
                    {table.truncatedNote}
                  </p>
                ) : null}
              </div>
            ))}
          </div>
        ))}
      </CardContent>

      <CardFooter className="flex-col items-start gap-1 border-t bg-muted/20 px-5 pt-4 text-xs text-muted-foreground print:border-neutral-300 print:bg-white print:text-neutral-800">
        <p>
          Provenance: <Mono className="text-foreground print:text-black">{summary.subjectId}@{summary.subjectVersion}</Mono>
        </p>
        {inputEntries.length > 0 ? (
          <p>
            Inputs:{' '}
            {inputEntries.map(([port, filename], idx) => (
              <span key={port}>
                {idx > 0 ? ' · ' : ''}
                <Mono className="text-foreground print:text-black">{port}</Mono>={filename}
              </span>
            ))}
          </p>
        ) : null}
        <p>
          Output SHA-256: <Hash value={summary.outputSha256} className="print:text-black" />
        </p>
        <p className="font-medium text-foreground print:text-black">
          Scientific validation: {summary.scientificValidation}
        </p>
      </CardFooter>
    </Card>
  );
}
