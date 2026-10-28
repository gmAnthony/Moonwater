import { testedBrowsers } from '../workbench/policy.ts';

export function ValidationAboutPage() {
  return (
    <article className="mw-measure mw-prose space-y-4">
      <h1 className="mw-title">Validation</h1>
      <p>These dimensions stay separate. A green-looking word in one row does not promote the others.</p>
      <div className="mw-table-wrap">
      <table className="mw-table">
        <caption className="sr-only">Evidence dimensions</caption>
        <thead><tr><th>Dimension</th><th>What it can say</th></tr></thead>
        <tbody>
          <tr><td>Tool maturity</td><td>planned, experimental, released, or deprecated</td></tr>
          <tr><td>Evidence provenance</td><td>illustrative, publisher-recorded, or browser-observed</td></tr>
          <tr><td>Component conformance</td><td>not tested, passed, failed, or passed with documented divergences</td></tr>
          <tr><td>Composition contracts</td><td>not checked, compatible, incompatible, or unknown</td></tr>
          <tr><td>Compiled equivalence</td><td>not tested, passed, or failed for one artifact</td></tr>
          <tr><td>Scientific validation</td><td>not provided, or provided with an explicit scope</td></tr>
        </tbody>
      </table>
      </div>
      <p>An illustrative record was written to exercise the catalog. It is not a laboratory result. A browser run is browser-observed and does not replace publisher evidence. Passing the cases in a suite does not prove universal correctness or clinical suitability.</p>
      <p>Unknown comparison-policy versions are unavailable, not successful. Editing a demo parameter drops the published expected output unless another published example uses that exact configuration.</p>
      <p>Tested browsers: {testedBrowsers.join(', ')}. Other browsers are not claimed.</p>
    </article>
  );
}

export function PrivacyAboutPage() {
  return (
    <article className="mw-measure mw-prose space-y-4">
      <h1 className="mw-title">Privacy</h1>
      <p>Browsing loads the catalog snapshot, its documents, and an asset only when you open the example, evidence note, or download that names it. The page does not fetch every WASM module with the catalog.</p>
      <p>Preparation fetches the module, fixture, and expected file for the selected example, then checks size and SHA-256. Execution happens in a worker. That worker replaces fetch, XMLHttpRequest, and WebSocket with functions that fail. It does not receive researcher files. This build has no upload control.</p>
      <p>Cancel terminates the worker. A timeout also terminates it. The worker is not a general security sandbox; only the reviewed calibration module in this snapshot is wired to an adapter.</p>
      <p>The site does not use accounts, analytics, session recording, remote fonts, or an error service. It does not write run inputs, outputs, or configuration to local storage. URLs may contain the tool id, version, tab, example id, and catalog filters. They do not contain fixture bytes or parameter values.</p>
      <p>Export browser run report and Download recipe JSON are explicit downloads. They stay on this computer unless you move the file.</p>
      <p>The static preview sends a Content-Security-Policy that limits connections and workers to this origin. script-src also allows wasm-unsafe-eval so the reviewed module can compile. That token does not allow JavaScript eval. `npm run dev` does not send that policy, because the Vite development client needs a websocket. A production host must apply the headers in <code className="mw-inline-code">web/deploy-headers.txt</code>. Hashing a file does not prove who wrote it.</p>
    </article>
  );
}

export function NotFoundPage() {
  return (
    <div className="mw-measure space-y-2">
      <h1 className="mw-title">Page not in this catalog build</h1>
      <p className="mw-prose">The recipe composer and build jobs are not part of this build.</p>
    </div>
  );
}
