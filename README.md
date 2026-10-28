# Moonwater

Lab results for published Moonwater batches.

The page has two parts:

- **Tests that have been run** lists every panel on the certificates Moonwater publishes, with the laboratory result.
- **Run a test** lets someone choose a batch and a panel, then read that result without downloading the file first.

Numbers are read from the certificates linked on [trymoonwater.com/pages/lab-results](https://trymoonwater.com/pages/lab-results). The page does not retest a drink. Open the original certificate for the official record.

```bash
npm install
npm run dev
```

Refresh the parsed data after new certificates are added to `data/sources.json`:

```bash
python3 scripts/build_results.py --download --pdf-dir /tmp/coas
npm run check-results
```

The parser needs `pdftotext` from Poppler.
