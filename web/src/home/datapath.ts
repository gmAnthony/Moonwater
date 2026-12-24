/**
 * Figures for the home page's data-path section, copied from the committed
 * Moonwater vs. Python record; `datapath.test.ts` re-reads it so the page
 * cannot drift from it.
 */

export const DATAPATH_RECORD_PATH = 'benchmarks/results/v1.7.0-python-comparison.md';
export const DATAPATH_RECORD_JSON = 'benchmarks/results/v1.7.0-python-comparison.json';
export const DATAPATH_SCRIPT_PATH = 'benchmarks/run_python_comparison.py';

export const DATAPATH_PROVENANCE = {
  gitCommit: 'd26464e3ff9b',
  machine: '4-vCPU cloud VM (Intel Xeon, Linux)',
  inputBytes: 110434440,
  reads: 200000,
  python: 'Python 3.13.18',
  biopython: '1.89',
  seqkit: 'seqkit v2.10.0',
} as const;

const MB = (bytes: number) => bytes / 1e6;

export type LaneId = 'moonwater' | 'python' | 'biopython';

/** One stage of a lane's data path, as the code does it. */
export type Stage = { label: string; detail: string };

export type Lane = {
  id: LaneId;
  /** Result name in the record. */
  resultName: string;
  label: string;
  /** What happens to the data inside this program, in a few words. */
  how: string;
  medianMs: number;
  rssMiB: number;
  /** Peak memory of the same program on an empty file: what it holds before any data arrives. */
  emptyRssMiB: number;
  /** Read buffer, parse, compute, kept: from the code each lane runs. */
  stages: readonly [Stage, Stage, Stage, Stage];
  /** Installed bytes needed to run it, from the record's `sizesBytes`. */
  sizeBytes: number;
  sizeParts: readonly string[];
  /** Pieces a block of input breaks into once parsed: 1 = scanned in place. */
  pieces: number;
};

export const SIZES = {
  moonwaterNativeBinary: 694640,
  moonwaterWasmModule: 117080,
  pythonInterpreterAndStdlib: 56348157,
  plainPythonScript: 955,
  biopythonAndNumpy: 69285563,
  seqkitBinary: 19697848,
} as const;

export const LANES: readonly Lane[] = [
  {
    id: 'moonwater',
    resultName: 'moonwater-seq-stats',
    label: 'Moonwater',
    how: 'scans the buffer in place',
    medianMs: 81.4,
    rssMiB: 2.4,
    emptyRssMiB: 2.3,
    // crates/seq-stats/src/main.rs (256 KiB BufReader), crates/seqio/src/fastq.rs
    // (try_for_each_record: borrowed FastqRecordRef slices), seq-stats Accumulator.
    stages: [
      { label: '256 KiB buffer', detail: 'read() fills one reused buffer' },
      { label: 'view in place', detail: 'each read is a slice of the buffer, no copy' },
      { label: 'count bytes', detail: 'histogram of bases and lengths' },
      { label: 'a few KiB kept', detail: 'counters only; the buffer is refilled' },
    ],
    sizeBytes: SIZES.moonwaterNativeBinary,
    sizeParts: ['moonwaterNativeBinary'],
    pieces: 1,
  },
  {
    id: 'python',
    resultName: 'Plain Python',
    label: 'Plain Python',
    how: 'a new string per line',
    medianMs: 596.4,
    rssMiB: 14.3,
    emptyRssMiB: 10.9,
    // The plain-Python script in benchmarks/run_python_comparison.py; io.TextIOWrapper reads 8 KiB chunks.
    stages: [
      { label: '8 KiB buffer', detail: 'text mode: decoded to str' },
      { label: '4 str per read', detail: 'readline() copies every line into a new object' },
      { label: 'interpreter loop', detail: 'bytecode per read' },
      { label: 'list of lengths', detail: 'one entry per read, for N50' },
    ],
    sizeBytes: SIZES.pythonInterpreterAndStdlib + SIZES.plainPythonScript,
    sizeParts: ['pythonInterpreterAndStdlib', 'plainPythonScript'],
    pieces: 4,
  },
  {
    id: 'biopython',
    resultName: 'Biopython SeqIO.parse',
    label: 'Biopython',
    how: 'a new object per read',
    medianMs: 1722.0,
    rssMiB: 41.7,
    emptyRssMiB: 38.3,
    // Bio/SeqIO/QualityIO.py FastqIteratorAbstractBaseClass.__next__ (Biopython 1.89).
    stages: [
      { label: '8 KiB buffer', detail: 'text mode: decoded to str' },
      { label: 'objects per read', detail: 'SeqRecord, Seq, and a list of 250 quality ints' },
      { label: 'interpreter loop', detail: 'bytecode per read' },
      { label: 'list of lengths', detail: 'one entry per read, for N50' },
    ],
    sizeBytes: SIZES.pythonInterpreterAndStdlib + SIZES.biopythonAndNumpy,
    sizeParts: ['pythonInterpreterAndStdlib', 'biopythonAndNumpy'],
    pieces: 9,
  },
];

export const SEQKIT = { resultName: 'seqkit stats -a', medianMs: 324.2, rssMiB: 27.3, sizeBytes: SIZES.seqkitBinary } as const;

export const fmtMB = (bytes: number) => {
  const mb = MB(bytes);
  return mb < 10 ? `${mb.toFixed(1)} MB` : `${Math.round(mb)} MB`;
};

export const inputMB = () => Math.round(MB(DATAPATH_PROVENANCE.inputBytes));

export const MIB = 1024 * 1024;
/** Peak memory of the same program on an empty file: its fixed cost. */
export const emptyRssBytes = (lane: Lane) => lane.emptyRssMiB * MIB;
/** Peak memory in bytes, so it shares a unit with file and install sizes. */
export const rssBytes = (lane: Lane) => lane.rssMiB * MIB;
