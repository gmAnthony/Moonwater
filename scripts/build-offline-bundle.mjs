#!/usr/bin/env node
/**
 * Build a self-contained, air-gapped Moonwater offline bundle (.tar.gz).
 *
 * Usage:
 *   node scripts/build-offline-bundle.mjs \
 *     --version <VER> \
 *     --target <TARGET> \
 *     --binary <PATH> \
 *     --web-dist <DIR> \
 *     --out <TAR_GZ_PATH>
 *
 * Zero external dependencies (Node.js 22+ built-in modules only).
 */

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '..');

function parseArgs(argv) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') {
      printUsage(0);
    }
    if (!arg.startsWith('--')) {
      fail(`unexpected positional argument: ${arg}`);
    }
    const key = arg.slice(2);
    const val = argv[i + 1];
    if (val === undefined || val.startsWith('--')) {
      fail(`missing value for --${key}`);
    }
    opts[key] = val;
    i += 1;
  }

  for (const required of ['version', 'target', 'binary', 'web-dist', 'out']) {
    if (!opts[required]) {
      fail(`missing required flag --${required}`);
    }
  }
  return opts;
}

function printUsage(exitCode) {
  const out = exitCode === 0 ? console.log : console.error;
  out(
    'Usage: node scripts/build-offline-bundle.mjs ' +
      '--version <VER> --target <TARGET> --binary <PATH> --web-dist <DIR> --out <TAR_GZ_PATH>'
  );
  process.exit(exitCode);
}

function fail(message) {
  console.error(`error: ${message}`);
  process.exit(1);
}

function sha256File(filePath) {
  const hash = createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return hash.digest('hex');
}

function walkFiles(dir) {
  const results = [];
  if (!fs.existsSync(dir)) {
    return results;
  }
  const entries = fs.readdirSync(dir, { withFileTypes: true });
  entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walkFiles(full));
    } else if (entry.isFile()) {
      results.push(full);
    }
  }
  return results;
}

function toPosixRelative(baseDir, filePath) {
  return path.relative(baseDir, filePath).split(path.sep).join('/');
}

function buildReadmeOffline(version, target, isWindows) {
  const binRel = isWindows ? 'bin\\moonwater.exe' : './bin/moonwater';
  const verifyCmd = isWindows ? 'pwsh ./verify-offline.ps1' : './verify-offline.sh';
  return `# Moonwater Offline Bundle (v${version} — ${target})

This self-contained archive packages the native \`moonwater\` CLI binary and the
complete offline \`moonwater.dev\` catalog and WebAssembly workbench for
air-gapped, low-bandwidth, or offline laboratories.

## 1. Verify Bundle Integrity (Offline)

Run the bundled verification script before use:

\`\`\`bash
${verifyCmd}
\`\`\`

This checks every digest in \`SHA256SUMS.txt\`, executes CLI smoke tests
(\`list --json\`, \`seq-stats\`, and \`verify-receipt\` round-trip), and confirms
\`web/catalog/snapshot.json\` parses cleanly.

## 2. Run the Native CLI Offline

\`${binRel}\` has zero runtime dependencies and makes zero network calls:

\`\`\`bash
${binRel} list
${binRel} describe moonwater.seq-stats
${
  isWindows
    ? `'>s1\`nACGTACGT\`n' | ${binRel} run moonwater.seq-stats --config '{"format":"fasta"}'`
    : `printf '>s1\\nACGTACGT\\n' | ${binRel} run moonwater.seq-stats --config '{"format":"fasta"}'`
}
\`\`\`

## 3. Launch the Local Zero-Upload Workbench (Optional)

Serve the bundled static catalog and browser WASM workbench strictly on
\`127.0.0.1\` using Python 3.10+ (standard library only):

\`\`\`bash
python3 scripts/serve-offline.py --port 8080
\`\`\`

Then open \`http://127.0.0.1:8080/\` in a local browser. All WASM execution runs
in-browser with strict Content-Security-Policy headers (\`default-src 'self'\`,
\`connect-src 'self'\`, \`Referrer-Policy: no-referrer\`) and zero outbound
network requests or telemetry.

## Privacy & Scientific Validation Notice

- **Zero network / zero telemetry (Constitution Article 3):** Neither
  \`${isWindows ? 'bin/moonwater.exe' : 'bin/moonwater'}\` nor \`scripts/serve-offline.py\` transmits data, performs
  update checks, or contacts external hosts.
- **Experimental status (Constitution Article 2):** All shipped microtools are
  \`experimental\` with \`scientificValidation: "not-provided"\`. Independently
  validate outputs before clinical or production decision-making.
- **License:** Dual-licensed under \`MIT OR Apache-2.0\`.
`;
}

function resolvePythonExecutable() {
  const candidates = process.env.PYTHON ? [process.env.PYTHON] : ['python3', 'python'];
  for (const candidate of candidates) {
    try {
      execFileSync(candidate, ['--version'], { stdio: 'ignore' });
      return candidate;
    } catch {
      // Try next candidate.
    }
  }
  fail('python3 (or python) is required to build deterministic .zip offline bundles');
}

function createDeterministicZip(baseDir, bundleName, outPath, executableRelPaths) {
  const pythonExe = resolvePythonExecutable();
  const pyScript = [
    'import os, sys, zipfile',
    'base_dir, bundle_name, out_path = sys.argv[1], sys.argv[2], sys.argv[3]',
    'exec_set = set(sys.argv[4:])',
    'bundle_root = os.path.join(base_dir, bundle_name)',
    'files = []',
    'for root, dirs, names in os.walk(bundle_root):',
    '    dirs.sort()',
    '    for name in sorted(names):',
    '        full = os.path.join(root, name)',
    '        rel = os.path.relpath(full, bundle_root).replace(os.sep, "/")',
    '        files.append((rel, full))',
    'files.sort(key=lambda item: item[0])',
    'with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:',
    '    for rel, full in files:',
    '        arcname = f"{bundle_name}/{rel}"',
    '        info = zipfile.ZipInfo(filename=arcname, date_time=(2026, 1, 1, 0, 0, 0))',
    '        info.compress_type = zipfile.ZIP_DEFLATED',
    '        info.create_system = 3',
    '        mode = 0o100755 if rel in exec_set else 0o100644',
    '        info.external_attr = mode << 16',
    '        with open(full, "rb") as fh:',
    '            zf.writestr(info, fh.read())',
  ].join('\n');

  execFileSync(pythonExe, ['-c', pyScript, baseDir, bundleName, outPath, ...executableRelPaths], {
    stdio: 'inherit',
  });
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const version = opts.version;
  const target = opts.target;
  const binaryPath = path.resolve(opts.binary);
  const webDistDir = path.resolve(opts['web-dist']);
  const outPath = path.resolve(opts.out);

  if (!/^[0-9A-Za-z._+-]+$/.test(version)) {
    fail(`invalid --version: ${version}`);
  }
  if (!/^[0-9A-Za-z._-]+$/.test(target)) {
    fail(`invalid --target: ${target}`);
  }
  if (!fs.existsSync(binaryPath) || !fs.statSync(binaryPath).isFile()) {
    fail(`binary not found: ${binaryPath}`);
  }
  if (!fs.existsSync(webDistDir) || !fs.statSync(webDistDir).isDirectory()) {
    fail(`web-dist directory not found: ${webDistDir}`);
  }
  for (const requiredRel of ['index.html', 'catalog/snapshot.json', 'catalog/documents.json']) {
    const requiredFile = path.join(webDistDir, requiredRel);
    if (!fs.existsSync(requiredFile) || !fs.statSync(requiredFile).isFile()) {
      fail(`required file missing from --web-dist: ${requiredRel}`);
    }
  }

  const serveOfflineSrc = path.join(REPO_ROOT, 'scripts', 'packaging', 'serve-offline.py');
  const verifyOfflineShSrc = path.join(REPO_ROOT, 'scripts', 'packaging', 'verify-offline.sh');
  const verifyOfflinePs1Src = path.join(REPO_ROOT, 'scripts', 'packaging', 'verify-offline.ps1');
  if (!fs.existsSync(serveOfflineSrc)) {
    fail(`missing helper script: ${serveOfflineSrc}`);
  }
  if (!fs.existsSync(verifyOfflineShSrc)) {
    fail(`missing helper script: ${verifyOfflineShSrc}`);
  }
  if (!fs.existsSync(verifyOfflinePs1Src)) {
    fail(`missing helper script: ${verifyOfflinePs1Src}`);
  }

  const isWindows =
    path.basename(binaryPath).toLowerCase().endsWith('.exe') ||
    target.toLowerCase().includes('windows');
  const archiveFormat = outPath.toLowerCase().endsWith('.zip') ? 'zip' : 'tar.gz';
  const binFileName = isWindows ? 'moonwater.exe' : 'moonwater';
  const binRel = `bin/${binFileName}`;

  const bundleName = `moonwater-offline-${version}-${target}`;
  const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), 'moonwater-offline-'));

  try {
    const stageDir = path.join(tmpBase, bundleName);
    const binDir = path.join(stageDir, 'bin');
    const scriptsDir = path.join(stageDir, 'scripts');
    const webDir = path.join(stageDir, 'web');

    fs.mkdirSync(binDir, { recursive: true });
    fs.mkdirSync(scriptsDir, { recursive: true });

    // 1. Copy native CLI binary.
    const binDest = path.join(binDir, binFileName);
    fs.copyFileSync(binaryPath, binDest);
    if (!isWindows) {
      fs.chmodSync(binDest, 0o755);
    }

    // 2. Copy built static web/dist site (including catalog/ and sealed WASM assets).
    fs.cpSync(webDistDir, webDir, { recursive: true });

    // 3. Copy helper scripts (POSIX and PowerShell verifiers).
    const serveDest = path.join(scriptsDir, 'serve-offline.py');
    fs.copyFileSync(serveOfflineSrc, serveDest);
    fs.chmodSync(serveDest, 0o755);

    const verifyShDest = path.join(stageDir, 'verify-offline.sh');
    fs.copyFileSync(verifyOfflineShSrc, verifyShDest);
    fs.chmodSync(verifyShDest, 0o755);

    const verifyPs1Dest = path.join(stageDir, 'verify-offline.ps1');
    fs.copyFileSync(verifyOfflinePs1Src, verifyPs1Dest);

    // 4. Write concise air-gapped README.
    fs.writeFileSync(
      path.join(stageDir, 'README-OFFLINE.md'),
      buildReadmeOffline(version, target, isWindows),
      'utf8'
    );

    // 5. Write deterministic BUNDLE_MANIFEST.json (no timestamps or host paths).
    const manifestDest = path.join(stageDir, 'BUNDLE_MANIFEST.json');
    const manifest = {
      schemaVersion: 1,
      version,
      target,
      binary: binRel,
      archiveFormat,
      serveScript: 'scripts/serve-offline.py',
      verifyScripts: ['verify-offline.sh', 'verify-offline.ps1'],
      catalogSnapshot: 'web/catalog/snapshot.json',
      catalogDocuments: 'web/catalog/documents.json',
    };
    fs.writeFileSync(manifestDest, `${JSON.stringify(manifest, null, 2)}\n`, 'utf8');

    // 6. Copy license files if present in repository root.
    for (const licenseFile of ['LICENSE-MIT', 'LICENSE-APACHE']) {
      const src = path.join(REPO_ROOT, licenseFile);
      if (fs.existsSync(src) && fs.statSync(src).isFile()) {
        fs.copyFileSync(src, path.join(stageDir, licenseFile));
      }
    }

    // 7. Generate deterministic SHA256SUMS.txt in sorted POSIX path order.
    const checksumTargets = [
      manifestDest,
      binDest,
      serveDest,
      verifyShDest,
      verifyPs1Dest,
      path.join(webDir, 'catalog', 'snapshot.json'),
      path.join(webDir, 'catalog', 'documents.json'),
      ...walkFiles(path.join(webDir, 'catalog', 'assets')),
    ];

    const entries = checksumTargets
      .map((absPath) => ({
        rel: toPosixRelative(stageDir, absPath),
        abs: absPath,
      }))
      .sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));

    const sumsLines = entries.map((entry) => `${sha256File(entry.abs)}  ${entry.rel}\n`);
    fs.writeFileSync(path.join(stageDir, 'SHA256SUMS.txt'), sumsLines.join(''), 'utf8');

    const totalFiles = walkFiles(stageDir).length;

    // 8. Create archive (.zip or .tar.gz).
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    if (archiveFormat === 'zip') {
      const execRelPaths = ['scripts/serve-offline.py', 'verify-offline.sh'];
      if (!isWindows) {
        execRelPaths.push(binRel);
      }
      createDeterministicZip(tmpBase, bundleName, outPath, execRelPaths);
    } else {
      execFileSync('tar', ['-C', tmpBase, '-czf', outPath, bundleName], {
        stdio: 'inherit',
      });
    }

    const stat = fs.statSync(outPath);
    const mib = (stat.size / (1024 * 1024)).toFixed(2);
    console.log(
      `Built offline bundle: ${outPath} (${stat.size} bytes / ${mib} MiB, ` +
        `${totalFiles} files, ${entries.length} checksummed)`
    );
  } finally {
    fs.rmSync(tmpBase, { recursive: true, force: true });
  }
}

main();
