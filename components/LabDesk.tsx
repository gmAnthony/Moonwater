"use client";

import { useMemo, useRef, useState } from "react";
import { formatDate, parseSelectionKey, resultClass, selectionKey, subtitle } from "@/lib/format";
import type { Catalog, Panel, Selection, TestRow } from "@/lib/types";

const TEST_ORDER = [
  "cannabinoids",
  "potency",
  "residual-solvents",
  "solvents",
  "pesticides",
  "heavy-metals",
  "metals",
  "microbials",
  "microbial",
  "mycotoxins",
  "foreign-matter",
  "foreign-matter-2",
];

function testRank(id: string): number {
  const index = TEST_ORDER.indexOf(id);
  return index === -1 ? 99 : index;
}

function sortRows(items: TestRow[]): TestRow[] {
  return [...items].sort(
    (a, b) => testRank(a.test.id) - testRank(b.test.id) || a.test.name.localeCompare(b.test.name),
  );
}

export function LabDesk({ catalog }: { catalog: Catalog }) {
  const rows = useMemo<TestRow[]>(() => {
    const flat: TestRow[] = [];
    for (const report of catalog.reports) {
      for (const lot of report.lots) {
        for (const test of [...lot.tests].sort((a, b) => testRank(a.id) - testRank(b.id))) {
          flat.push({
            reportId: report.id,
            listedDate: report.listedDate,
            listedProduct: report.listedProduct,
            doseMg: report.doseMg,
            coaUrl: report.coaUrl,
            batch: lot.batch,
            productName: lot.productName,
            sampleId: lot.sampleId,
            lab: lot.lab,
            test,
          });
        }
      }
    }
    return flat.sort((a, b) => b.listedDate.localeCompare(a.listedDate) || a.batch.localeCompare(b.batch));
  }, [catalog]);

  const lots = useMemo(() => {
    const seen = new Map<string, TestRow>();
    for (const row of rows) {
      const key = selectionKey(row.reportId, row.batch);
      if (!seen.has(key)) seen.set(key, row);
    }
    return [...seen.values()].sort((a, b) => a.batch.localeCompare(b.batch));
  }, [rows]);

  const testNames = useMemo(() => [...new Set(rows.map((row) => row.test.name))].sort(), [rows]);
  const resultNames = useMemo(() => [...new Set(rows.map((row) => row.test.result))].sort(), [rows]);

  const [query, setQuery] = useState("");
  const [testFilter, setTestFilter] = useState("all");
  const [resultFilter, setResultFilter] = useState("all");
  const [lotKey, setLotKey] = useState(lots[0] ? selectionKey(lots[0].reportId, lots[0].batch) : "");
  const [testId, setTestId] = useState(lots[0]?.test.id ?? "");
  const [phase, setPhase] = useState<"idle" | "running" | "done" | "error">("idle");
  const [panel, setPanel] = useState<Panel | null>(null);
  const [ran, setRan] = useState<Selection | null>(null);
  const [error, setError] = useState<string | null>(null);
  const resultRef = useRef<HTMLDivElement>(null);

  const selectedLot = lots.find((lot) => selectionKey(lot.reportId, lot.batch) === lotKey) ?? lots[0];
  const testsForLot = selectedLot
    ? sortRows(rows.filter((row) => row.reportId === selectedLot.reportId && row.batch === selectedLot.batch))
    : [];
  const selectedTest = testsForLot.find((row) => row.test.id === testId) ?? testsForLot[0];

  const filtered = rows.filter((row) => {
    const haystack = `${row.listedProduct} ${row.productName} ${row.batch} ${row.lab} ${row.test.name}`.toLowerCase();
    if (query && !haystack.includes(query.trim().toLowerCase())) return false;
    if (testFilter !== "all" && row.test.name !== testFilter) return false;
    if (resultFilter !== "all" && row.test.result !== resultFilter) return false;
    return true;
  });

  function chooseLot(nextKey: string) {
    setLotKey(nextKey);
    const parsed = parseSelectionKey(nextKey);
    const nextTests = parsed
      ? sortRows(rows.filter((row) => row.reportId === parsed.reportId && row.batch === parsed.batch))
      : [];
    if (!nextTests.some((row) => row.test.id === testId) && nextTests[0]) {
      setTestId(nextTests[0].test.id);
    }
  }

  async function runTest(selection: Selection) {
    setLotKey(selectionKey(selection.reportId, selection.batch));
    setTestId(selection.testId);
    setPhase("running");
    setError(null);
    setRan(selection);
    const started = Date.now();
    try {
      const params = new URLSearchParams({
        reportId: selection.reportId,
        batch: selection.batch,
        test: selection.testId,
      });
      const response = await fetch(`/api/panel?${params.toString()}`);
      const body = (await response.json()) as Panel | { error: string };
      const wait = 450 - (Date.now() - started);
      if (wait > 0) await new Promise((resolve) => setTimeout(resolve, wait));
      if (!response.ok || !("rows" in body)) {
        setPanel(null);
        setPhase("error");
        setError("error" in body ? body.error : "That test could not be read.");
        return;
      }
      setPanel(body);
      setPhase("done");
    } catch {
      setPhase("error");
      setPanel(null);
      setError("The result could not be loaded. Try the run again.");
    }
    resultRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }

  function submitRun() {
    if (!selectedTest) return;
    void runTest({
      reportId: selectedTest.reportId,
      batch: selectedTest.batch,
      testId: selectedTest.test.id,
    });
  }

  const ranRow = ran
    ? rows.find((row) => row.reportId === ran.reportId && row.batch === ran.batch && row.test.id === ran.testId)
    : undefined;
  const lotCount = lots.length;
  const reportCount = catalog.reports.length;

  return (
    <div className="page">
      <header className="mast">
        <div className="mast-inner">
          <p className="brand">
            <MoonMark />
            Moonwater
          </p>
          <h1>Lab results</h1>
          <p className="lede">
            Tests the lab has already run, the result on each certificate, and a way to run any one of them and read it here.
          </p>
          <p className="stats">
            <span>{reportCount} certificates</span>
            <span>{lotCount} batches</span>
            <span>{rows.length} tests</span>
          </p>
        </div>
      </header>

      <main>
        <section className="runner" aria-labelledby="run-heading">
          <div className="runner-copy">
            <p className="eyebrow">Run a test</p>
            <h2 id="run-heading">Pick a batch and see the result</h2>
            <p>
              Choose the batch printed on the can and the test you want. Running it shows the result the laboratory reported for that panel.
            </p>
          </div>
          <form
            className="runner-form"
            onSubmit={(event) => {
              event.preventDefault();
              submitRun();
            }}
          >
            <label>
              Batch
              <select value={lotKey} onChange={(event) => chooseLot(event.target.value)}>
                {lots.map((lot) => (
                  <option key={selectionKey(lot.reportId, lot.batch)} value={selectionKey(lot.reportId, lot.batch)}>
                    {lot.batch} — {lot.listedProduct}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Test
              <select value={selectedTest?.test.id ?? ""} onChange={(event) => setTestId(event.target.value)}>
                {testsForLot.map((row) => (
                  <option key={row.test.id} value={row.test.id}>
                    {row.test.name} · {row.test.result}
                  </option>
                ))}
              </select>
            </label>
            <button type="submit" className="run" disabled={!selectedTest || phase === "running"}>
              {phase === "running" ? "Running…" : "Run test"}
            </button>
          </form>
          <div ref={resultRef} className="result" aria-live="polite">
            {phase === "idle" && (
              <p className="result-empty">The result will show here after you run a test.</p>
            )}
            {phase === "running" && <p className="result-empty">Reading the certificate…</p>}
            {phase === "error" && <p className="result-error">{error}</p>}
            {phase === "done" && panel && ranRow && <ResultCard panel={panel} row={ranRow} />}
          </div>
        </section>

        <section className="history" aria-labelledby="history-heading">
          <div className="history-head">
            <div>
              <p className="eyebrow">Already reported</p>
              <h2 id="history-heading">Tests that have been run</h2>
            </div>
            <p className="history-note">{catalog.labNote}</p>
          </div>
          <div className="filters">
            <label className="search">
              Search
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder="Batch, product, or lab"
                type="search"
              />
            </label>
            <label>
              Test
              <select value={testFilter} onChange={(event) => setTestFilter(event.target.value)}>
                <option value="all">All tests</option>
                {testNames.map((name) => (
                  <option key={name}>{name}</option>
                ))}
              </select>
            </label>
            <label>
              Result
              <select value={resultFilter} onChange={(event) => setResultFilter(event.target.value)}>
                <option value="all">All results</option>
                {resultNames.map((name) => (
                  <option key={name}>{name}</option>
                ))}
              </select>
            </label>
            <p className="count">
              Showing {filtered.length} of {rows.length}
            </p>
          </div>
          <div className="table-wrap">
            <table>
              <thead>
                <tr>
                  <th>Date</th>
                  <th>Product</th>
                  <th>Batch</th>
                  <th>Test</th>
                  <th>Result</th>
                  <th>
                    <span className="sr">Run</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {filtered.map((row) => {
                  const active =
                    ran?.reportId === row.reportId && ran.batch === row.batch && ran.testId === row.test.id && phase === "done";
                  return (
                    <tr key={`${row.reportId}-${row.batch}-${row.test.id}`} className={active ? "active" : undefined}>
                      <td data-label="Date">{formatDate(row.listedDate)}</td>
                      <td data-label="Product">
                        <span className="product">{row.listedProduct}</span>
                        <span className="quiet">{row.lab}</span>
                      </td>
                      <td data-label="Batch">
                        <span className="batch">{row.batch}</span>
                      </td>
                      <td data-label="Test">
                        {row.test.name}
                        {row.test.dateTested && <span className="quiet">Tested {row.test.dateTested}</span>}
                      </td>
                      <td data-label="Result">
                        <span className={resultClass(row.test.result)}>{row.test.result}</span>
                        {subtitle(row.test) && <span className="quiet">{subtitle(row.test)}</span>}
                      </td>
                      <td>
                        <button
                          type="button"
                          className="text-run"
                          onClick={() =>
                            void runTest({ reportId: row.reportId, batch: row.batch, testId: row.test.id })
                          }
                        >
                          Run
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {filtered.length === 0 && <p className="result-empty">No tests match that filter.</p>}
          </div>
        </section>
      </main>
      <footer>
        <p>
          Figures come from the certificates Moonwater publishes. Open the original file for the official record.{" "}
          <a href="https://trymoonwater.com/pages/lab-results">Certificate list</a>
        </p>
      </footer>
    </div>
  );
}

function ResultCard({ panel, row }: { panel: Panel; row: TestRow }) {
  const resultAt = panel.columns.findIndex((column) => column === "Result" || column.startsWith("Result ("));
  const flagged = panel.rows.flatMap((cells) => {
    if (cells[0].startsWith("Total") || resultAt < 0) return [];
    const value = cells[resultAt];
    if (!value || value === "ND" || value === "—") return [];
    return [`${cells[0]} ${value}`];
  });
  return (
    <article className="certificate">
      <header>
        <div>
          <p className="eyebrow">{row.lab}</p>
          <h3>
            {panel.name} · {row.batch}
          </h3>
          <p>
            {row.listedProduct}
            {row.sampleId ? ` · Sample ${row.sampleId}` : ""}
          </p>
        </div>
        <span className={resultClass(panel.result)}>{panel.result}</span>
      </header>
      <dl className="meta">
        <div>
          <dt>Tested</dt>
          <dd>{panel.dateTested ?? "—"}</dd>
        </div>
        <div>
          <dt>Method</dt>
          <dd>{panel.method ?? "See certificate"}</dd>
        </div>
        <div>
          <dt>Analytes</dt>
          <dd>{panel.rows.length ? panel.rows.length : "Summary only"}</dd>
        </div>
      </dl>
      {panel.highlights.length > 0 && (
        <ul className="highlights">
          {panel.highlights.map((item) => (
            <li key={item.label}>
              <span>{item.label}</span>
              <strong>{item.value}</strong>
            </li>
          ))}
        </ul>
      )}
      {panel.rows.length > 0 && (
        <>
          <p className="analyte-summary">
            {flagged.length === 0
              ? "Every analyte in this panel was not detected."
              : flagged.length <= 4
                ? `Above ND: ${flagged.join(", ")}.`
                : `${flagged.length} analytes were above ND.`}
          </p>
          <div className="analyte-wrap">
            <table>
              <thead>
                <tr>
                  {panel.columns.map((column) => (
                    <th key={column}>{column}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {panel.rows.map((cells, index) => (
                  <tr key={`${cells[0]}-${index}`}>
                    {cells.map((cell, cellIndex) => (
                      <td key={`${panel.columns[cellIndex]}-${cell}`} className={cell === "ND" ? "nd" : undefined}>
                        {cell}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      {panel.note && <p className="note">{panel.note}</p>}
      <p className="coa-link">
        <a href={row.coaUrl} target="_blank" rel="noreferrer">
          Open the certificate
        </a>
      </p>
    </article>
  );
}

function MoonMark() {
  return (
    <svg className="moon" viewBox="0 0 32 32" aria-hidden="true">
      <circle cx="16" cy="16" r="15" fill="none" stroke="currentColor" strokeWidth="1.4" />
      <path d="M18.5 7.5a8.2 8.2 0 1 0 6 13.2A8.6 8.6 0 0 1 18.5 7.5Z" fill="currentColor" />
    </svg>
  );
}
