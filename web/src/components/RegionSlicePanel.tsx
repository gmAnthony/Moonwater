import { useRef, useState } from 'react';
import { ChevronDown, FolderOpen, RotateCcw, Scissors } from 'lucide-react';
import { Badge } from './ui/badge.tsx';
import { Button } from './ui/button.tsx';
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from './ui/collapsible.tsx';
import { Input } from './ui/input.tsx';
import { Mono } from './design.tsx';
import {
  indexAcceptForKind,
  indexLabelForKind,
  indexPlaceholderForKind,
  loadLocalIndexFile,
  sliceLocalFileWithIndex,
  type LoadedIndexInfo,
  type LocalRegionSliceResult,
  type PortIndexKind,
} from '../workbench/indexing.ts';
import { formatByteCount } from '../workbench/environment.ts';

export function RegionSlicePanel({
  kind,
  sourceFile,
  activeSlice,
  disabled,
  portLabel,
  testIdPrefix,
  onSliceApplied,
  onSliceCleared,
}: {
  kind: PortIndexKind;
  sourceFile: File;
  activeSlice?: LocalRegionSliceResult;
  disabled: boolean;
  portLabel?: string;
  testIdPrefix: string;
  onSliceApplied: (result: LocalRegionSliceResult) => Promise<void> | void;
  onSliceCleared: () => Promise<void> | void;
}) {
  const [open, setOpen] = useState(false);
  const [indexInfo, setIndexInfo] = useState<LoadedIndexInfo | null>(null);
  const [region, setRegion] = useState('');
  const [slicing, setSlicing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sourceSig, setSourceSig] = useState(`${sourceFile.name}:${sourceFile.size}`);
  const indexInputRef = useRef<HTMLInputElement | null>(null);

  const nextSig = `${sourceFile.name}:${sourceFile.size}`;
  if (nextSig !== sourceSig) {
    setSourceSig(nextSig);
    setIndexInfo(null);
    setRegion('');
    setError(null);
  }

  const label = indexLabelForKind(kind);
  const accept = indexAcceptForKind(kind);
  const scopeSuffix = portLabel ? ` for port ${portLabel}` : '';

  async function handleIndexUpload(file: File | undefined) {
    if (!file) return;
    setError(null);
    try {
      const parsed = await loadLocalIndexFile(kind, file);
      setIndexInfo(parsed);
      setOpen(true);
    } catch (err) {
      setIndexInfo(null);
      setError(err instanceof Error ? err.message : `Could not parse index file "${file.name}".`);
    }
  }

  async function handleSlice() {
    if (!indexInfo) {
      setError(`Load a ${label} index file first.`);
      return;
    }
    setSlicing(true);
    setError(null);
    try {
      const result = await sliceLocalFileWithIndex(sourceFile, indexInfo, region);
      await onSliceApplied(result);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Region slicing failed.');
    } finally {
      setSlicing(false);
    }
  }

  return (
    <Collapsible
      open={open || Boolean(activeSlice)}
      onOpenChange={setOpen}
      data-testid={`${testIdPrefix}-panel`}
      className="rounded-lg border bg-muted/20"
    >
      <CollapsibleTrigger asChild>
        <button
          type="button"
          className="flex w-full items-center justify-between gap-2 px-3 py-2.5 text-left text-xs font-medium text-foreground transition-colors hover:bg-muted/40"
        >
          <span className="flex flex-wrap items-center gap-2">
            <Scissors className="size-3.5 text-muted-foreground" />
            <span>
              Random-access region slice (<Mono>{label}</Mono>) via <Mono>File.slice()</Mono>
            </span>
            {activeSlice ? (
              <Badge variant="secondary" className="font-mono text-[0.6875rem]">
                Sliced: {activeSlice.region}
              </Badge>
            ) : null}
          </span>
          <ChevronDown className="size-3.5 shrink-0 text-muted-foreground" />
        </button>
      </CollapsibleTrigger>

      <CollapsibleContent className="space-y-3 border-t px-3 py-3 text-xs">
        <p className="text-muted-foreground">
          {kind === 'bam'
            ? 'Load a local .bai or .csi index to extract only overlapping BAM alignments via File.slice() without reading the whole file into RAM.'
            : kind === 'tabix'
              ? 'Load a local .tbi or Tabix .csi index for a BGZF-compressed file (.vcf.gz, .bed.gz, .gff3.gz) to slice matching plain-text records + headers locally.'
              : 'Load a local .fai index for an uncompressed FASTA file to extract one contig (for example chr17) or sub-region via File.slice().'}
        </p>

        <div className="flex flex-wrap items-center gap-2">
          <input
            ref={indexInputRef}
            type="file"
            aria-label={`Select ${label} index file${scopeSuffix}`}
            className="hidden"
            accept={accept}
            onChange={(event) => {
              void handleIndexUpload(event.target.files?.[0]);
              event.target.value = '';
            }}
          />
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={disabled || slicing}
            onClick={() => indexInputRef.current?.click()}
          >
            <FolderOpen /> Load {label} index
          </Button>
          {indexInfo ? (
            <span data-testid={`${testIdPrefix}-index-loaded`} className="text-muted-foreground">
              Index: <Mono className="text-foreground">{indexInfo.filename}</Mono>{' '}
              <Badge variant="outline" className="ml-1 font-mono text-[0.6875rem]">{indexInfo.formatLabel}</Badge>
              {indexInfo.contigs.length > 0 ? ` · ${indexInfo.contigs.length} contigs` : null}
            </span>
          ) : (
            <span className="text-muted-foreground">No index loaded.</span>
          )}
        </div>

        {indexInfo && indexInfo.contigs.length > 0 ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-muted-foreground">Contigs:</span>
            {indexInfo.contigs.slice(0, 8).map((contig) => (
              <button
                key={contig}
                type="button"
                disabled={disabled || slicing}
                onClick={() => setRegion(contig)}
                className="rounded border bg-background px-1.5 py-0.5 font-mono text-[0.7rem] text-foreground transition-colors hover:bg-muted"
              >
                {contig}
              </button>
            ))}
            {indexInfo.contigs.length > 8 ? (
              <span className="text-muted-foreground">+{indexInfo.contigs.length - 8} more</span>
            ) : null}
          </div>
        ) : null}

        <div className="flex flex-wrap items-center gap-2">
          <Input
            type="text"
            value={region}
            disabled={disabled || slicing}
            aria-label={`Genomic region${scopeSuffix}`}
            placeholder={indexPlaceholderForKind(kind)}
            className="h-8 max-w-sm bg-background font-mono text-xs"
            onChange={(event) => setRegion(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && indexInfo && region.trim().length > 0 && !disabled && !slicing) {
                event.preventDefault();
                void handleSlice();
              }
            }}
          />
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={disabled || slicing || !indexInfo || region.trim().length === 0}
            onClick={() => void handleSlice()}
          >
            <Scissors /> {slicing ? 'Slicing…' : 'Slice region locally'}
          </Button>
          {activeSlice ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={disabled || slicing}
              onClick={() => {
                setError(null);
                void onSliceCleared();
              }}
            >
              <RotateCcw /> Clear slice
            </Button>
          ) : null}
        </div>

        {error ? (
          <p data-testid={`${testIdPrefix}-error`} className="text-xs text-destructive">
            {error}
          </p>
        ) : null}

        {activeSlice ? (
          <div
            data-testid={`${testIdPrefix}-summary`}
            className="space-y-1 rounded-md border bg-background px-3 py-2 text-xs text-muted-foreground"
          >
            <p className="text-foreground">
              Active slice <Mono>{activeSlice.region}</Mono> ({activeSlice.indexFormat}):{' '}
              {activeSlice.kind === 'fasta' ? (
                <>
                  <Mono>{activeSlice.basesEmitted ?? 0}</Mono> bases (<Mono>&gt;{activeSlice.fastaHeader}</Mono>)
                </>
              ) : (
                <>
                  <Mono>{activeSlice.recordsEmitted ?? 0}</Mono> records emitted
                  {typeof activeSlice.recordsInspected === 'number'
                    ? ` (${activeSlice.recordsInspected} inspected, ${activeSlice.chunksQueried ?? 0} BGZF chunks)`
                    : ''}
                </>
              )}
              {' · '}read <Mono>{formatByteCount(activeSlice.bytesReadFromBlob)}</Mono> of{' '}
              <Mono>{formatByteCount(activeSlice.sourceBytes)}</Mono> locally via <Mono>File.slice()</Mono>.
            </p>
            <p>
              ADR-0008 provenance receipts bind the SHA-256 of the sliced bytes fed into the tool.
            </p>
          </div>
        ) : null}
      </CollapsibleContent>
    </Collapsible>
  );
}
