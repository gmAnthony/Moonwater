/**
 * Project Moonwater — Zero-Upload Oncology Pre-Flight Portal UI controller.
 *
 * License: MIT OR Apache-2.0
 */

import {
  DEMO_ASSET_PATHS,
  DEMO_INTRAOP_GENOME_SIZES,
  DEMO_INTRAOP_PROBES_BED,
  formatByteCount,
  resolveBrowserExecutionProfile,
  runBamPhiRedaction,
  runIntraoperativeMethylationTicks,
  runSomaticPanelPreflight,
} from './oncology.mjs';

/**
 * @param {string} id
 * @returns {HTMLElement}
 */
function byId(id) {
  const el = document.getElementById(id);
  if (!el) throw new Error(`Missing element #${id}`);
  return el;
}

/**
 * @param {string} url
 * @returns {Promise<Blob>}
 */
async function fetchDemoBlob(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`Failed to fetch demo fixture ${url} (HTTP ${res.status})`);
  return await res.blob();
}

/**
 * @param {string} filename
 * @param {Uint8Array | string} payload
 * @param {string} mimeType
 */
function triggerDownload(filename, payload, mimeType) {
  const blob =
    typeof payload === 'string'
      ? new Blob([payload], { type: mimeType })
      : (() => {
          const copy = new Uint8Array(new ArrayBuffer(payload.byteLength));
          copy.set(payload);
          return new Blob([copy], { type: mimeType });
        })();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

/**
 * Escape HTML special characters for safe rendering.
 * @param {unknown} value
 * @returns {string}
 */
function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

// 1. Show execution profile (Constitution Article 5: execution-only tuning)
const profile = resolveBrowserExecutionProfile();
byId('env-profile').textContent = `Execution profile: ${profile.tier} tier · ${formatByteCount(profile.chunkBytes)} File.slice() streaming chunks · zero bytes uploaded.`;

// 2. Tab switching
const tabButtons = [...document.querySelectorAll('[data-tab]')];
const tabPanels = [...document.querySelectorAll('[data-panel]')];
for (const btn of tabButtons) {
  btn.addEventListener('click', () => {
    const target = btn.getAttribute('data-tab');
    for (const b of tabButtons) {
      const active = b.getAttribute('data-tab') === target;
      b.classList.toggle('active', active);
      b.setAttribute('aria-selected', String(active));
    }
    for (const p of tabPanels) {
      if (p instanceof HTMLElement) {
        p.hidden = p.getAttribute('data-panel') !== target;
      }
    }
  });
}

// 3. Workflow 1: Somatic Panel & Tumor-Normal Pre-Flight
/**
 * @param {boolean} useDemo
 */
async function executePreflight(useDemo) {
  const statusEl = byId('preflight-status');
  const outEl = byId('preflight-output');
  outEl.hidden = true;
  statusEl.textContent = 'Running 4-step dual-sink somatic panel QC locally in WebAssembly…';

  try {
    let tumorAlignments;
    let normalAlignments;
    let panelTargets;
    let fingerprintSites;
    /** @type {Uint8Array | null} */
    let tumorIndexBytes = null;
    let region = null;

    if (useDemo) {
      [tumorAlignments, normalAlignments, panelTargets, fingerprintSites] = await Promise.all([
        fetchDemoBlob(DEMO_ASSET_PATHS.tumorBam),
        fetchDemoBlob(DEMO_ASSET_PATHS.normalBam),
        fetchDemoBlob(DEMO_ASSET_PATHS.panelTargetsBed),
        fetchDemoBlob(DEMO_ASSET_PATHS.fingerprintSitesVcf),
      ]);
    } else {
      const fTumor = /** @type {HTMLInputElement} */ (byId('in-tumor-bam')).files?.[0];
      const fNormal = /** @type {HTMLInputElement} */ (byId('in-normal-bam')).files?.[0];
      const fBed = /** @type {HTMLInputElement} */ (byId('in-panel-bed')).files?.[0];
      const fVcf = /** @type {HTMLInputElement} */ (byId('in-sites-vcf')).files?.[0];
      if (!fTumor || !fNormal || !fBed || !fVcf) {
        statusEl.textContent = 'Select Tumor BAM, Normal BAM, Panel BED, and Fingerprinting VCF (or click Run synthetic panel demo).';
        return;
      }
      tumorAlignments = fTumor;
      normalAlignments = fNormal;
      panelTargets = fBed;
      fingerprintSites = fVcf;

      const fIdx = /** @type {HTMLInputElement} */ (byId('in-tumor-index')).files?.[0];
      const rawRegion = /** @type {HTMLInputElement} */ (byId('in-tumor-region')).value.trim();
      if (fIdx && rawRegion) {
        tumorIndexBytes = new Uint8Array(await fIdx.arrayBuffer());
        region = rawRegion;
      }
    }

    const res = await runSomaticPanelPreflight({
      tumorAlignments,
      normalAlignments,
      panelTargets,
      fingerprintSites,
      tumorIndexBytes,
      region,
    });

    const onTargetPct =
      res.gate.onTargetReadFraction !== null
        ? `${(Number.parseFloat(res.gate.onTargetReadFraction) * 100).toFixed(1)}%`
        : 'n/a';

    const sliceNote = res.regionSlice
      ? `<p class="muted">Pre-sliced Tumor BAM region <code>${esc(res.regionSlice.region)}</code> (${esc(res.regionSlice.indexFormat)}): read ${formatByteCount(res.regionSlice.bytesReadFromBlob)} of ${formatByteCount(res.regionSlice.sourceBytes)} via <code>File.slice()</code> (${res.regionSlice.recordsEmitted} alignments emitted).</p>`
      : '';

    const findingsHtml = res.gate.findings.map((f) => `<li>${esc(f)}</li>`).join('');
    const dropoutRows =
      res.gate.dropoutTargets.length > 0
        ? `<h3>Exon / Target Drop-Out Intervals (&lt; ${esc(res.panelDepth.dropoutDepth ?? 100)}x)</h3>
           <table><thead><tr><th>Chrom</th><th>Start</th><th>End</th><th>Mean Depth</th></tr></thead><tbody>
           ${res.gate.dropoutTargets
             .map(
               (t) =>
                 `<tr><td><code>${esc(t.chrom)}</code></td><td>${esc(t.start)}</td><td>${esc(t.end)}</td><td><code>${esc(t.meanDepth)}x</code></td></tr>`,
             )
             .join('')}
           </tbody></table>`
        : '';

    outEl.innerHTML = `
      <div class="gate-banner gate-${esc(res.gate.status)}">
        <strong>Pre-Flight Gate: ${esc(res.gate.status)}</strong>
        <ul>${findingsHtml}</ul>
      </div>
      ${sliceNote}
      <div class="metrics-grid">
        <div class="metric-card"><div class="label">On-Target Reads</div><div class="value">${esc(onTargetPct)}</div></div>
        <div class="metric-card"><div class="label">Exon Drop-Outs</div><div class="value">${esc(res.gate.dropoutTargetCount)}</div></div>
        <div class="metric-card"><div class="label">Tumor–Normal Identity</div><div class="value">${esc(res.gate.identityVerdict)}</div></div>
        <div class="metric-card"><div class="label">FFPE Strand-Biased Sites</div><div class="value">${esc(res.gate.strandBiasedSites.length)}</div></div>
      </div>
      ${dropoutRows}
      <div class="actions">
        <button type="button" id="btn-dl-preflight-receipt" class="btn">Download ADR-0008 Receipt (.json)</button>
      </div>
    `;
    outEl.hidden = false;
    byId('btn-dl-preflight-receipt').addEventListener('click', () => {
      triggerDownload('somatic-panel-preflight.receipt.json', res.receiptJson, 'application/json');
    });
    statusEl.textContent = `Completed (${res.streamingSteps.length}/${res.stepResults.length} steps streamed via moonwater-stream-v1; zero uploads).`;
  } catch (err) {
    statusEl.textContent = `Error: ${err instanceof Error ? err.message : String(err)}`;
  }
}

byId('btn-preflight-demo').addEventListener('click', () => void executePreflight(true));
byId('btn-preflight-run').addEventListener('click', () => void executePreflight(false));

// 4. Workflow 2: Local BAM PHI Redaction
/**
 * @param {boolean} useDemo
 */
async function executeBamRedact(useDemo) {
  const statusEl = byId('redact-status');
  const outEl = byId('redact-output');
  outEl.hidden = true;
  statusEl.textContent = 'Streaming BAM through moonwater.bam-redact@1.0.0 locally…';

  try {
    let alignments;
    if (useDemo) {
      alignments = await fetchDemoBlob(DEMO_ASSET_PATHS.phiSampleBam);
    } else {
      const f = /** @type {HTMLInputElement} */ (byId('in-redact-bam')).files?.[0];
      if (!f) {
        statusEl.textContent = 'Select a local BAM file (or click Redact synthetic PHI BAM).';
        return;
      }
      alignments = f;
    }

    const seed = Number.parseInt(/** @type {HTMLInputElement} */ (byId('in-redact-seed')).value, 10) || 42;
    const res = await runBamPhiRedaction({ alignments, seed });

    outEl.innerHTML = `
      <div class="gate-banner gate-PASS">
        <strong>BAM PHI Redaction Complete (Seed ${esc(seed)})</strong>
        <p class="muted">Scrubbed <code>@RG</code>, <code>@PG</code>, <code>@CO</code>, read names, sequences, and non-structural aux tags locally with zero bytes uploaded.</p>
      </div>
      <div class="metrics-grid">
        <div class="metric-card"><div class="label">Redacted BAM Size</div><div class="value">${esc(formatByteCount(res.redactedBytes.byteLength))}</div></div>
        <div class="metric-card"><div class="label">Output SHA-256</div><div class="value">${esc(res.outputDigest.sha256.slice(0, 16))}…</div></div>
      </div>
      <div class="actions">
        <button type="button" id="btn-dl-redacted-bam" class="btn btn-primary">Download Redacted BAM (.bam)</button>
        <button type="button" id="btn-dl-redact-receipt" class="btn">Download ADR-0008 Receipt (.json)</button>
      </div>
    `;
    outEl.hidden = false;
    byId('btn-dl-redacted-bam').addEventListener('click', () => {
      triggerDownload('redacted-reproducer.bam', res.redactedBytes, 'application/octet-stream');
    });
    byId('btn-dl-redact-receipt').addEventListener('click', () => {
      triggerDownload('bam-redact.receipt.json', res.receiptJson, 'application/json');
    });
    statusEl.textContent = 'Completed BAM redaction locally via moonwater-stream-v1.';
  } catch (err) {
    statusEl.textContent = `Error: ${err instanceof Error ? err.message : String(err)}`;
  }
}

byId('btn-redact-demo').addEventListener('click', () => void executeBamRedact(true));
byId('btn-redact-run').addEventListener('click', () => void executeBamRedact(false));

// 5. Workflow 3: Intraoperative Nanopore Methylation Stream
byId('btn-intraop-demo').addEventListener('click', async () => {
  const statusEl = byId('intraop-status');
  const outEl = byId('intraop-output');
  outEl.hidden = true;
  statusEl.textContent = 'Running 4 incremental intraoperative methylation ticks locally…';

  try {
    const [batchBam, priorBed, modelBlob] = await Promise.all([
      fetchDemoBlob(DEMO_ASSET_PATHS.modBatchBam),
      fetchDemoBlob(DEMO_ASSET_PATHS.priorPileupBed),
      fetchDemoBlob(DEMO_ASSET_PATHS.demoMlpModel),
    ]);
    const probesBlob = new Blob([DEMO_INTRAOP_PROBES_BED], { type: 'text/plain' });
    const genomeBlob = new Blob([DEMO_INTRAOP_GENOME_SIZES], { type: 'text/plain' });

    const res = await runIntraoperativeMethylationTicks({
      batches: [
        { label: '5 min', alignments: batchBam },
        { label: '15 min', alignments: batchBam },
        { label: '30 min', alignments: batchBam },
        { label: '45 min', alignments: batchBam },
      ],
      initialPriorPileup: priorBed,
      probes: probesBlob,
      genome: genomeBlob,
      model: modelBlob,
    });

    const rows = res.ticks
      .map(
        (t) => `<tr>
          <td><strong>${esc(t.label)}</strong></td>
          <td>${esc(t.coveredFeatureCount)} / ${esc(t.totalFeatureCount)}</td>
          <td><code>${esc(t.predictedLabel)}</code></td>
          <td><code>${esc(t.confidence ?? 'n/a')}</code></td>
          <td><code>${esc(t.topMargin ?? 'n/a')}</code></td>
          <td>${t.abstained ? `ABSTAIN (${esc(t.abstentionReasons.join(', '))})` : 'CALLED'}</td>
          <td>${esc(t.elapsedMs)} ms</td>
        </tr>`,
      )
      .join('');

    const finalTick = res.ticks[res.ticks.length - 1];
    outEl.innerHTML = `
      <table>
        <thead>
          <tr><th>Tick</th><th>Covered Probes</th><th>Predicted Class</th><th>Confidence</th><th>Margin</th><th>Abstention Gate</th><th>Latency</th></tr>
        </thead>
        <tbody>${rows}</tbody>
      </table>
      <p class="muted">Synthetic non-clinical demo weights only (<code>modelSha256: ${esc(finalTick.modelSha256.slice(0, 16))}…</code>; <code>scientificValidation: "not-provided"</code>).</p>
      <div class="actions">
        <button type="button" id="btn-dl-intraop-receipt" class="btn">Download Final Tick ADR-0008 Receipt (.json)</button>
      </div>
    `;
    outEl.hidden = false;
    byId('btn-dl-intraop-receipt').addEventListener('click', () => {
      triggerDownload('intraop-methylation-final-tick.receipt.json', finalTick.receiptJson, 'application/json');
    });
    statusEl.textContent = `Completed ${res.ticks.length} intraoperative ticks locally with exact monoid accumulation.`;
  } catch (err) {
    statusEl.textContent = `Error: ${err instanceof Error ? err.message : String(err)}`;
  }
});
