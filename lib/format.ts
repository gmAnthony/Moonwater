const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];

export function formatDate(value: string | null): string {
  if (!value) return "—";
  const iso = value.match(/^(\d{4})-(\d{2})-(\d{2})$/);
  if (iso) {
    return `${MONTHS[Number(iso[2]) - 1]} ${Number(iso[3])}, ${iso[1]}`;
  }
  return value;
}

export function selectionKey(reportId: string, batch: string): string {
  return `${reportId}|${batch}`;
}

export function parseSelectionKey(value: string): { reportId: string; batch: string } | null {
  const splitAt = value.indexOf("|");
  if (splitAt <= 0) return null;
  return { reportId: value.slice(0, splitAt), batch: value.slice(splitAt + 1) };
}

export function resultClass(result: string): string {
  const name = result.toLowerCase();
  if (name === "pass" || name === "not detected") return "pill pass";
  if (name === "fail") return "pill fail";
  if (name === "complete" || name === "tested") return "pill complete";
  return "pill";
}

export function subtitle(test: { result: string; highlights: { value: string }[]; findings: string[] }): string {
  if (test.highlights[0]) return test.highlights[0].value;
  const finding = test.findings.find((item) => item.toLowerCase() !== test.result.toLowerCase());
  return finding ?? "";
}
