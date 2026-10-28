#!/usr/bin/env python3
"""Turn published Moonwater certificates into catalog and panel JSON.

Downloads are not stored in the repo. Pass a directory of PDFs named
00.pdf, 01.pdf, ... in the same order as data/sources.json, or let the
script download them.

  python3 scripts/build_results.py --pdf-dir /tmp/coas
  python3 scripts/build_results.py --check
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCES_PATH = ROOT / "data" / "sources.json"
CATALOG_PATH = ROOT / "data" / "catalog.json"
PANELS_PATH = ROOT / "data" / "panels.json"

SUMMARY_TESTS = [
    "Cannabinoids",
    "Residual Solvents",
    "Microbials",
    "Mycotoxins",
    "Pesticides",
    "Heavy Metals",
    "Foreign Matter",
]
SUMMARY_RE = re.compile(
    r"^(" + "|".join(SUMMARY_TESTS) + r")\s+(\d{2}/\d{2}/\d{4})\s+"
    r"(Complete|Pass|Fail|Not Detected|Tested)\s*$"
)
STATUS = {"Tested", "Pass", "Fail", "N/A"}
VALUE = r"(?:ND|<LOQ|[\d.]+)"
CANNABINOID_RE = re.compile(
    rf"^(?P<name>.+?)\s{{2,}}(?P<lod>[\d.]+)\s+(?P<loq>[\d.]+)\s+"
    rf"(?P<mg>{VALUE})\s+(?P<ml>{VALUE})(?:\s+(?P<pct>{VALUE}))?\s*$"
)
TOTAL_RE = re.compile(
    rf"^(?P<name>Total(?:\s+THC|\s+CBD)?)\s+(?P<mg>{VALUE})\s+"
    rf"(?P<ml>{VALUE})(?:\s+(?P<pct>{VALUE}))?\s*$"
)
CLEARWATER_RE = re.compile(
    rf"^(?P<name>THCa|Δ9-THC|Δ8-THC|THCV|CBDa|CBD|CBDVa|CBDV|CBN|CBGa|CBG|CBC|Total)"
    rf"\s+(?P<loq>[\d.]+)?\s*(?P<mg>{VALUE})\s+(?P<ml>{VALUE})\s*$"
)
NAME_FIXES = {
    "A atoxins": "Aflatoxins",
    "Cy uthrin": "Cyfluthrin",
    "Tri oxystrobin": "Trifloxystrobin",
}


def slug(value: str) -> str:
    cleaned = re.sub(r"[^a-z0-9]+", "-", value.lower()).strip("-")
    return cleaned or "item"


def clean_name(name: str) -> str:
    name = re.sub(r"\s+", " ", name).strip(" -")
    return NAME_FIXES.get(name, name)


def iso_date(value: str) -> str:
    month, day, year = value.split("/")
    return f"{year}-{month}-{day}"


def dose_mg(product: str) -> int | None:
    match = re.search(r"(\d+)\s*mg", product, re.I)
    return int(match.group(1)) if match else None


def coa_url(file_id: str) -> str:
    return f"https://drive.google.com/file/d/{file_id}/view"


def pdf_text(path: Path) -> str:
    return subprocess.check_output(
        ["pdftotext", "-layout", str(path), "-"], text=True, errors="replace"
    )


def blank_test(name: str, result: str, date_tested: str | None = None) -> dict:
    return {
        "id": slug(name),
        "name": name,
        "dateTested": date_tested,
        "result": result,
        "method": None,
        "highlights": [],
        "findings": [],
        "analyteCount": 0,
        "columns": [],
        "rows": [],
        "note": None,
    }


def findings_from_rows(rows: list[list[str]], result_index: int, label_index: int = 0) -> list[str]:
    detected = []
    for row in rows:
        result = row[result_index]
        if result in {"ND", "—", ""}:
            continue
        detected.append(f"{row[label_index]} {result}")
    if detected:
        return detected[:6]
    if rows:
        return ["None detected"]
    return []


def parse_summary(page: str) -> list[tuple[str, str, str]]:
    found = []
    for line in page.splitlines():
        match = SUMMARY_RE.match(line.strip())
        if match:
            found.append((match.group(1), match.group(2), match.group(3)))
    return found


def section_slices(text: str) -> dict[str, str]:
    lines = text.splitlines()
    marks: list[tuple[int, str]] = []
    for index, line in enumerate(lines):
        stripped = line.strip()
        for name in SUMMARY_TESTS:
            if stripped.startswith(name) and not re.search(r"\d{2}/\d{2}/\d{4}", stripped):
                marks.append((index, name))
                break
    sections: dict[str, str] = {}
    for position, (start, name) in enumerate(marks):
        end = marks[position + 1][0] if position + 1 < len(marks) else len(lines)
        # Keep the first body for each test. Summary pages repeat the name.
        sections.setdefault(name, "\n".join(lines[start + 1 : end]))
    return sections


def method_in(text: str) -> str | None:
    match = re.search(r"Testing Method:\s*(.+)", text)
    if not match:
        return None
    method = match.group(1).strip()
    method = method.split(";")[0].strip()
    return method or None


def parse_cannabinoids(section: str) -> tuple[list[str], list[list[str]], list[dict]]:
    concentration = "mg/g" if re.search(r"\bmg/g\b", section) else "mg/mL"
    columns = [
        "Analyte",
        "LOD (mg/unit)",
        "LOQ (mg/unit)",
        "Result (mg/unit)",
        f"Result ({concentration})",
        "Result (%)",
    ]
    rows = []
    for raw in section.splitlines():
        line = raw.strip()
        total = TOTAL_RE.match(line)
        if total and total.group("name") != "Total":
            rows.append(
                [
                    clean_name(total.group("name")),
                    "—",
                    "—",
                    total.group("mg"),
                    total.group("ml"),
                    total.group("pct") or "—",
                ]
            )
            continue
        match = CANNABINOID_RE.match(line)
        if not match:
            continue
        name = clean_name(match.group("name"))
        if name in {"Analyte", "Total"} or name.startswith("mg/"):
            continue
        rows.append(
            [
                name,
                match.group("lod"),
                match.group("loq"),
                match.group("mg"),
                match.group("ml"),
                match.group("pct") or "—",
            ]
        )
    if rows and all(row[5] == "—" for row in rows):
        columns = columns[:-1]
        rows = [row[:-1] for row in rows]
    highlights = []
    for label in ("Total THC", "Total Δ9-THC", "Δ9-THC", "Total CBD"):
        for row in rows:
            if row[0] == label and row[3] not in {"—", ""}:
                unit = "mg/unit" if row[3] not in {"ND", "<LOQ"} else ""
                highlights.append(
                    {"label": label, "value": f"{row[3]} {unit}".strip()}
                )
                break
    return columns, rows, highlights


def tokens_of(line: str) -> tuple[str, list[str]] | None:
    match = re.match(r"^(?P<name>.+?)\s{2,}(?P<rest>\S.*?)\s*$", line.strip())
    if not match:
        return None
    name = clean_name(match.group("name"))
    if name in {"Analyte", "PPM", "PPB", "CFU/g", "mg/unit"} or name.startswith(
        ("Testing", "Date ", "LOD", "LOQ")
    ):
        return None
    return name, match.group("rest").split()


def row_from_tokens(name: str, tokens: list[str], with_limit: bool) -> list[str] | None:
    if not tokens or tokens[-1] not in STATUS:
        return None
    status = tokens[-1]
    body = tokens[:-1]
    if not body:
        return None
    result = body[-1]
    if result not in {"ND", "<LOQ"} and not re.fullmatch(r"[\d.]+", result):
        return None
    numbers = body[:-1]
    if not numbers or not all(re.fullmatch(r"[\d.]+", token) for token in numbers):
        return None
    if len(numbers) == 1:
        return [name, numbers[0], "—", "—", result, status]
    if len(numbers) == 2:
        return [name, numbers[0], numbers[1], "—", result, status]
    if len(numbers) >= 3 and with_limit:
        return [name, numbers[0], numbers[1], numbers[2], result, status]
    if len(numbers) >= 3:
        return [name, numbers[0], numbers[1], "—", result, status]
    return None


def parse_single_column(section: str, with_limit: bool = False) -> list[list[str]]:
    rows = []
    pending_name = ""
    for raw in section.splitlines():
        line = raw.strip()
        if not line or line.startswith(("Testing Method", "Date Tested")):
            pending_name = ""
            continue
        if any(marker in line for marker in ("LIMS", "All Rights", "Laboratory Director", "All analyses")):
            pending_name = ""
            continue
        if line.endswith("-") and not re.search(r"\s{2,}", line):
            pending_name = f"{pending_name} {line[:-1]}".strip()
            continue
        if pending_name and re.match(r"^[\d.<]", line):
            row = row_from_tokens(clean_name(pending_name), line.split(), with_limit)
            pending_name = ""
            if row:
                rows.append(row)
            continue
        parsed = tokens_of(line)
        if parsed is None:
            if pending_name:
                parsed = tokens_of(f"{pending_name} {line}")
                pending_name = ""
            elif (
                rows
                and re.fullmatch(r"[A-Za-z][A-Za-z0-9 /-]{1,40}", line)
                and (rows[-1][0].endswith(("/", "-", ",")) or rows[-1][0][-1].isdigit())
            ):
                rows[-1][0] = clean_name(f"{rows[-1][0]} {line}")
            continue
        name, tokens = parsed
        if pending_name:
            name = clean_name(f"{pending_name} {name}")
            pending_name = ""
        row = row_from_tokens(name, tokens, with_limit)
        if row:
            rows.append(row)
    return rows


def parse_pesticides(section: str) -> list[list[str]]:
    rows = []
    pattern = re.compile(
        rf"^(?P<left>.+?\s{{2,}}.+\s(?:Tested|Pass|Fail))\s{{2,}}(?P<right>.+)$"
    )
    for raw in section.splitlines():
        line = raw.strip()
        if not line or any(marker in line for marker in ("LIMS", "All Rights", "Laboratory Director")):
            continue
        match = pattern.match(line)
        if not match:
            continue
        left = parse_pesticide_side(match.group("left"))
        right_text = match.group("right").strip()
        right = parse_pesticide_side(right_text)
        if left:
            rows.append(left)
        if right:
            rows.append(right)
        elif re.fullmatch(r"[A-Za-z][A-Za-z-]{2,30}", right_text) and rows:
            target = -2 if left and len(rows) >= 2 else -1
            rows[target][0] = clean_name(f"{rows[target][0]} {right_text}")
    return rows


def parse_pesticide_side(side: str) -> list[str] | None:
    # Certificate columns are LOQ, LOD, then an optional limit.
    parsed = tokens_of(side if "  " in side else f"{side}  ")
    if parsed is None:
        return None
    name, tokens = parsed
    row = row_from_tokens(name, tokens, with_limit=True)
    if row is None:
        row = row_from_tokens(name, tokens, with_limit=False)
    if row and row[2] != "—":
        row[1], row[2] = row[2], row[1]
    return row


def safety_columns(include_loq: bool) -> list[str]:
    if include_loq:
        return ["Analyte", "LOD", "LOQ", "Limit", "Result", "Status"]
    return ["Analyte", "LOD", "Result", "Status"]


def shrink_columns(rows: list[list[str]]) -> tuple[list[str], list[list[str]]]:
    """Drop limit and LOQ columns when every value is blank."""
    if not rows:
        return [], []
    columns = ["Analyte", "LOD", "LOQ", "Limit", "Result", "Status"]
    keep = [True, False, False, False, True, True]
    for row in rows:
        for index in (1, 2, 3):
            if row[index] not in {"—", ""}:
                keep[index] = True
    columns = [column for column, enabled in zip(columns, keep) if enabled]
    slim = [[cell for cell, enabled in zip(row, keep) if enabled] for row in rows]
    return columns, slim


def apply_rows(test: dict, rows: list[list[str]], result_index: int = 4) -> None:
    columns, slim = shrink_columns(rows)
    test["columns"] = columns
    test["rows"] = slim
    test["analyteCount"] = len(slim)
    if columns:
        result_at = columns.index("Result") if "Result" in columns else result_index
        test["findings"] = findings_from_rows(slim, result_at)
    if not slim:
        test["note"] = "The lab reported this panel on the certificate. The analyte table could not be read from the file."


def parse_new_bloom_lot(batch: str, pages: list[str]) -> dict:
    text = "\n".join(pages)
    first = pages[0]
    product = next(
        (line.strip() for line in first.splitlines() if line.strip().startswith("Moonwater ")),
        batch,
    )
    sample = re.search(r"Sample ID:\s*(\S+)", first)
    received = re.search(r"Received:\s*(\d{2}/\d{2}/\d{4})", first)
    completed = re.search(r"Completed:\s*(\d{2}/\d{2}/\d{4})", first)
    summary = parse_summary(first)
    sections = section_slices(text)
    tests = []
    for name, date_tested, result in summary:
        test = blank_test(name, result, date_tested)
        section = sections.get(name, "")
        test["method"] = method_in(section)
        if name == "Cannabinoids":
            columns, rows, highlights = parse_cannabinoids(section)
            test["columns"] = columns
            test["rows"] = rows
            test["analyteCount"] = len(rows)
            test["highlights"] = highlights
            detected = [
                f"{row[0]} {row[3]} mg/unit"
                for row in rows
                if row[3] not in {"ND", "<LOQ", "—"} and not row[0].startswith("Total")
            ]
            below = [f"{row[0]} <LOQ" for row in rows if row[3] == "<LOQ"]
            test["findings"] = detected + below
            if highlights:
                test["findings"] = [f"{item['label']} {item['value']}" for item in highlights] + [
                    item for item in test["findings"] if item.split()[0] not in {"Total", "Δ9-THC"}
                ]
            test["findings"] = test["findings"][:6]
            if not rows:
                test["note"] = "Cannabinoid totals are on the certificate."
        elif name == "Foreign Matter":
            test["findings"] = [result]
            test["note"] = "Reported on the certificate summary. This panel has no analyte table."
        elif name == "Pesticides":
            apply_rows(test, parse_pesticides(section))
        elif name == "Microbials":
            apply_rows(test, parse_single_column(section))
        else:
            apply_rows(test, parse_single_column(section, with_limit=name == "Heavy Metals"))
        tests.append(test)
    return {
        "batch": batch,
        "productName": product,
        "sampleId": sample.group(1) if sample else None,
        "lab": "New Bloom Labs",
        "completed": completed.group(1) if completed else None,
        "received": received.group(1) if received else None,
        "tests": tests,
    }


def lot_code(page: str) -> str | None:
    batch = re.search(r"Batch#:\s*([A-Z0-9]+)", page)
    if batch:
        return batch.group(1)
    lot = re.search(r"External Lot ID:\s*([A-Z0-9]+)", page)
    if lot:
        return lot.group(1)
    return None


def group_new_bloom(text: str, fallback: str) -> list[dict]:
    groups: dict[str, list[str]] = {}
    order: list[str] = []
    current = None
    for page in text.split("\f"):
        if not page.strip():
            continue
        found = lot_code(page)
        if found:
            current = found
        elif current is None:
            current = fallback.split("/")[0]
        if current not in groups:
            order.append(current)
            groups[current] = []
        groups[current].append(page)
    return [parse_new_bloom_lot(batch, groups[batch]) for batch in order]


def parse_clearwater(text: str, listed_batch: str, listed_product: str) -> dict:
    test = blank_test("Cannabinoids", "Complete")
    test["method"] = "SOP017, SOP030"
    test["labNote"] = None
    rows = []
    for raw in text.splitlines():
        match = CLEARWATER_RE.match(raw.strip())
        if not match or match.group("name") == "Total":
            continue
        rows.append(
            [
                match.group("name"),
                "—",
                match.group("loq") or "—",
                match.group("mg"),
                match.group("ml"),
                "—",
            ]
        )
    total = re.search(r"([\d.]+)\s*mg/unit", text)
    if total:
        rows.append(["Total THC", "—", "—", total.group(1), "—", "—"])
        test["highlights"] = [{"label": "Total THC", "value": f"{total.group(1)} mg/unit"}]
        test["findings"] = [f"Total THC {total.group(1)} mg/unit"]
    created = re.search(r"Report Created:\s*(\d{2}/\d{2}/\d{4})", text)
    test["dateTested"] = created.group(1) if created else None
    test["columns"] = [
        "Analyte",
        "LOD (mg/unit)",
        "LOQ (mg/unit)",
        "Result (mg/unit)",
        "Result (mg/mL)",
        "Result (%)",
    ]
    test["rows"] = rows
    test["analyteCount"] = len(rows)
    test["note"] = (
        "Other panels in this Clearwater Biotech certificate are scanned images, "
        "so only the cannabinoid panel is shown here."
    )
    received = re.search(r"Sample Received:\s*(\d{2}/\d{2}/\d{4})", text)
    sample = re.search(r"Sample:\s*(\S+)", text)
    return {
        "batch": listed_batch,
        "productName": listed_product,
        "sampleId": sample.group(1) if sample else None,
        "lab": "Clearwater Biotech",
        "completed": created.group(1) if created else None,
        "received": received.group(1) if received else None,
        "tests": [test],
    }


def parse_infinite(text: str, listed_batch: str, listed_product: str) -> dict:
    names = {
        "Potency": "Potency",
        "Solvents": "Solvents",
        "Metals": "Metals",
        "Microbial": "Microbial",
        "Mycotoxins": "Mycotoxins",
        "Pesticides": "Pesticides",
        "Foreign": "Foreign matter",
    }
    tests = []
    for key, label in names.items():
        match = re.search(rf"\b{key}\b\s+(Pass|Fail|Tested)", text)
        if not match:
            continue
        test = blank_test(label, match.group(1))
        test["note"] = "Verdict copied from the certificate summary. Open the certificate for every analyte."
        test["findings"] = [match.group(1)]
        tests.append(test)
    potency = next((test for test in tests if test["name"] == "Potency"), None)
    total = re.search(r"Total THC:\s*([\d.]+\s*mg/pkg)", text)
    cbd = re.search(r"Total CBD:\s*([\d.]+\s*mg/pkg)", text)
    if potency and total:
        potency["highlights"].append({"label": "Total THC", "value": total.group(1)})
        potency["findings"] = [f"Total THC {total.group(1)}"]
    if potency and cbd:
        potency["highlights"].append({"label": "Total CBD", "value": cbd.group(1)})
    produced = re.search(r"Produced:\s*([A-Z][a-z]{2} \d{2}, \d{4})", text)
    sample = re.search(r"Sample ID:\s*(\S+)", text)
    return {
        "batch": listed_batch,
        "productName": listed_product,
        "sampleId": sample.group(1) if sample else None,
        "lab": "Infinite Chemical Analysis Labs",
        "completed": produced.group(1) if produced else None,
        "received": None,
        "tests": tests,
    }


def parse_pdf(text: str, source: dict) -> list[dict]:
    if "New Bloom Labs" in text:
        lots = group_new_bloom(text, source["batch"])
        if lots:
            return lots
    if "Infinite Chemical" in text:
        return [parse_infinite(text, source["batch"], source["product"])]
    if "Clearwater" in text or "clearwaterbiotech" in text:
        return [parse_clearwater(text, source["batch"], source["product"])]
    raise SystemExit(f"Unrecognized certificate for {source['batch']}")


def public_test(test: dict) -> dict:
    return {
        "id": test["id"],
        "name": test["name"],
        "dateTested": test["dateTested"],
        "result": test["result"],
        "method": test["method"],
        "highlights": test["highlights"],
        "findings": test["findings"],
        "analyteCount": test["analyteCount"],
        "note": test["note"],
    }


def public_panel(test: dict) -> dict:
    return {
        "columns": test["columns"],
        "rows": test["rows"],
        "note": test["note"],
        "method": test["method"],
        "highlights": test["highlights"],
        "result": test["result"],
        "dateTested": test["dateTested"],
        "name": test["name"],
    }


def build_from_texts(sources: list[dict], texts: list[str]) -> tuple[dict, dict]:
    reports = []
    panels = {}
    for index, source in enumerate(sources):
        lots = parse_pdf(texts[index], source)
        report_id = slug(f"{iso_date(source['date'])}-{source['batch']}")
        public_lots = []
        for lot in lots:
            public_tests = []
            for test in lot["tests"]:
                public_tests.append(public_test(test))
                panels[f"{report_id}|{lot['batch']}|{test['id']}"] = public_panel(test)
            public_lots.append({**lot, "tests": public_tests})
        reports.append(
            {
                "id": report_id,
                "listedDate": iso_date(source["date"]),
                "listedProduct": source["product"],
                "listedBatch": source["batch"],
                "doseMg": dose_mg(source["product"]),
                "coaUrl": coa_url(source["fileId"]),
                "lots": public_lots,
            }
        )
    catalog = {
        "source": "Certificates linked from https://trymoonwater.com/pages/lab-results",
        "labNote": "Each result is the value printed on the third-party certificate. This page does not retest the drink.",
        "reports": reports,
    }
    return catalog, panels


def download(file_id: str, dest: Path) -> None:
    url = f"https://drive.google.com/uc?export=download&id={file_id}"
    request = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
    with urllib.request.urlopen(request, timeout=90) as response:
        data = response.read()
    if not data.startswith(b"%PDF"):
        raise SystemExit(f"{file_id} did not download as a PDF")
    dest.write_bytes(data)


def assert_known(catalog: dict, panels: dict) -> None:
    def lot(batch: str) -> dict:
        for report in catalog["reports"]:
            for item in report["lots"]:
                if item["batch"] == batch:
                    return item
        raise AssertionError(f"missing lot {batch}")

    berry = lot("MWBT60LOT09")
    potency = next(test for test in berry["tests"] if test["name"] == "Cannabinoids")
    assert potency["result"] == "Complete", potency["result"]
    assert any(item["value"].startswith("66.682") for item in potency["highlights"]), potency["highlights"]
    metals = next(test for test in berry["tests"] if test["name"] == "Heavy Metals")
    assert metals["analyteCount"] >= 4, metals
    assert "None detected" in metals["findings"], metals["findings"]
    solvents = next(test for test in berry["tests"] if test["name"] == "Residual Solvents")
    assert any("Ethanol" in finding for finding in solvents["findings"]), solvents["findings"]
    pesticides = next(test for test in berry["tests"] if test["name"] == "Pesticides")
    assert pesticides["analyteCount"] >= 40, pesticides["analyteCount"]
    pest_panel = panels[next(key for key in panels if key.endswith("|MWBT60LOT09|pesticides"))]
    abamectin = next(row for row in pest_panel["rows"] if row[0] == "Abamectin")
    assert abamectin[1] == "0.028" and abamectin[2] == "0.098", abamectin
    solvent_panel = panels[next(key for key in panels if key.endswith("|MWBT60LOT09|residual-solvents"))]
    pentane = next(row for row in solvent_panel["rows"] if "Methylpentane" in row[0])
    assert "3.000" not in pentane[0], pentane
    ginger = lot("MWLG30LOT09")
    ginger_potency = next(test for test in ginger["tests"] if test["name"] == "Cannabinoids")
    assert any(item["value"].startswith("33.139") for item in ginger_potency["highlights"]), ginger_potency["highlights"]
    for panel in panels.values():
        for row in panel["rows"]:
            assert "LIMS" not in row[0] and "Moonwater" not in row[0], row[0]
    orange_pest = panels[next(key for key in panels if key.endswith("|MWO30LOT09|pesticides"))]
    assert any(row[0] == "Piperonyl Butoxide" for row in orange_pest["rows"])

    orange = lot("MWO30LOT09")
    orange_potency = next(test for test in orange["tests"] if test["name"] == "Cannabinoids")
    assert orange_potency["result"] == "Pass"
    assert any(item["value"].startswith("32.402") for item in orange_potency["highlights"])

    five = lot("MWO05_LOT02")
    assert five["lab"] == "Clearwater Biotech"
    five_potency = five["tests"][0]
    assert any(item["value"].startswith("5.08") for item in five_potency["highlights"])

    punch = lot("MWF5_LOT02")
    assert any(test["name"] == "Potency" for test in punch["tests"])
    ginger = lot("MWLG5_LOT02")
    assert ginger["lab"] == "Infinite Chemical Analysis Labs"
    ginger_potency = next(test for test in ginger["tests"] if test["name"] == "Potency")
    assert ginger_potency["result"] == "Pass"
    assert any("4.36" in item["value"] for item in ginger_potency["highlights"])

    panel = panels[next(key for key in panels if key.endswith("|MWBT60LOT09|cannabinoids"))]
    assert any(row[0] == "Δ9-THC" and row[3] == "66.682" for row in panel["rows"])


def fixture_check() -> None:
    section = """
Δ9-THC                                0.9009                   1.351                  66.682                  0.18837                   0.019
CBG                                   0.9009                   1.351                   <LOQ                     <LOQ                    <LOQ
Total THC                                                                             66.682                  0.18837                   0.019
"""
    _columns, rows, highlights = parse_cannabinoids(section)
    assert rows[0][3] == "66.682"
    assert any(item["value"].startswith("66.682") for item in highlights)
    metals = """
Arsenic                                                                     0.049                       0.097                                                ND                       Tested
Lead                                                                        0.049                       0.097                                                ND                       Tested
"""
    parsed = parse_single_column(metals)
    assert [row[0] for row in parsed] == ["Arsenic", "Lead"]
    assert parsed[0][4] == "ND"
    print("fixture checks passed")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pdf-dir", type=Path, default=Path("/tmp/coas"))
    parser.add_argument("--download", action="store_true")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.check:
        fixture_check()
        if CATALOG_PATH.exists() and PANELS_PATH.exists():
            assert_known(
                json.loads(CATALOG_PATH.read_text()),
                json.loads(PANELS_PATH.read_text()),
            )
            print("catalog checks passed")
        return

    sources = json.loads(SOURCES_PATH.read_text())
    args.pdf_dir.mkdir(parents=True, exist_ok=True)
    texts = []
    for index, source in enumerate(sources):
        path = args.pdf_dir / f"{index:02d}.pdf"
        if args.download or not path.exists():
            print(f"download {source['batch']}")
            download(source["fileId"], path)
        texts.append(pdf_text(path))
    catalog, panels = build_from_texts(sources, texts)
    assert_known(catalog, panels)
    CATALOG_PATH.write_text(json.dumps(catalog, indent=2) + "\n")
    PANELS_PATH.write_text(json.dumps(panels) + "\n")
    tests = sum(len(lot["tests"]) for report in catalog["reports"] for lot in report["lots"])
    print(f"wrote {len(catalog['reports'])} reports, {tests} tests, {len(panels)} panels")


if __name__ == "__main__":
    main()
