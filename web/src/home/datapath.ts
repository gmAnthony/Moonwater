/**
 * Figures for the home page's data-path section, copied from the committed
 * Moonwater vs. Python record; `datapath.test.ts` re-reads it so the page
 * cannot drift from it.
 */

export const DATAPATH_RECORD_PATH = 'benchmarks/results/v1.7.0-python-comparison.md';
export const DATAPATH_RECORD_JSON = 'benchmarks/results/v1.7.0-python-comparison.json';
export const DATAPATH_SCRIPT_PATH = 'benchmarks/run_python_comparison.py';

export const DATAPATH_PROVENANCE = {
  gitCommit: '30ecba20b6c6',
  machine: '4-vCPU cloud VM (Intel Xeon, Linux)',
  inputBytes: 110434440,
  reads: 200000,
  python: 'Python 3.13.18',
  biopython: '1.89',
  seqkit: 'seqkit v2.10.0',
} as const;

const MB = (bytes: number) => bytes / 1e6;

export type LaneId = 'moonwater' | 'python' | 'biopython';

export type Lane = {
  id: LaneId;
  /** Result name in the record. */
  resultName: string;
  label: string;
  /** What happens to the data inside this program, in a few words. */
  how: string;
  medianMs: number;
  rssMiB: number;
  /** Installed bytes needed to run it, from the record's `sizesBytes`. */
  sizeBytes: number;
  sizeParts: readonly string[];
  /** Pieces a block of input breaks into once parsed: 1 = scanned in place. */
  pieces: number;
};

export const SIZES = {
  moonwaterNativeBinary: 614448,
  moonwaterWasmModule: 110990,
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
    medianMs: 154.3,
    rssMiB: 6.6,
    sizeBytes: SIZES.moonwaterNativeBinary,
    sizeParts: ['moonwaterNativeBinary'],
    pieces: 1,
  },
  {
    id: 'python',
    resultName: 'Plain Python',
    label: 'Plain Python',
    how: 'a new string per line',
    medianMs: 435.7,
    rssMiB: 14.3,
    sizeBytes: SIZES.pythonInterpreterAndStdlib + SIZES.plainPythonScript,
    sizeParts: ['pythonInterpreterAndStdlib', 'plainPythonScript'],
    pieces: 4,
  },
  {
    id: 'biopython',
    resultName: 'Biopython SeqIO.parse',
    label: 'Biopython',
    how: 'a new object per read',
    medianMs: 1642.2,
    rssMiB: 41.7,
    sizeBytes: SIZES.pythonInterpreterAndStdlib + SIZES.biopythonAndNumpy,
    sizeParts: ['pythonInterpreterAndStdlib', 'biopythonAndNumpy'],
    pieces: 9,
  },
];

export const SEQKIT = { resultName: 'seqkit stats -a', medianMs: 325.2, rssMiB: 25.8, sizeBytes: SIZES.seqkitBinary } as const;

export const fmtMB = (bytes: number) => {
  const mb = MB(bytes);
  return mb < 1 ? `${mb.toFixed(1)} MB` : `${Math.round(mb)} MB`;
};

export const inputMB = () => Math.round(MB(DATAPATH_PROVENANCE.inputBytes));
