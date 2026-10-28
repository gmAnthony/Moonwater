export type Highlight = {
  label: string;
  value: string;
};

export type TestSummary = {
  id: string;
  name: string;
  dateTested: string | null;
  result: string;
  method: string | null;
  highlights: Highlight[];
  findings: string[];
  analyteCount: number;
  note: string | null;
};

export type Lot = {
  batch: string;
  productName: string;
  sampleId: string | null;
  lab: string;
  completed: string | null;
  received: string | null;
  tests: TestSummary[];
};

export type Report = {
  id: string;
  listedDate: string;
  listedProduct: string;
  listedBatch: string;
  doseMg: number | null;
  coaUrl: string;
  lots: Lot[];
};

export type Catalog = {
  source: string;
  labNote: string;
  reports: Report[];
};

export type Panel = {
  columns: string[];
  rows: string[][];
  note: string | null;
  method: string | null;
  highlights: Highlight[];
  result: string;
  dateTested: string | null;
  name: string;
};

export type TestRow = {
  reportId: string;
  listedDate: string;
  listedProduct: string;
  doseMg: number | null;
  coaUrl: string;
  batch: string;
  productName: string;
  sampleId: string | null;
  lab: string;
  test: TestSummary;
};

export type Selection = {
  reportId: string;
  batch: string;
  testId: string;
};
