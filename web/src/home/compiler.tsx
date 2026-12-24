import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '../components/ui/table.tsx';
import { FUSION_ROWS, speedup, type FusionRow } from './fusion.ts';
import { Reveal } from './reveal.tsx';
import './compiler.css';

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
