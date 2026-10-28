import panels from "@/data/panels.json";
import type { Panel } from "@/lib/types";

export function GET(request: Request) {
  const url = new URL(request.url);
  const reportId = url.searchParams.get("reportId") ?? "";
  const batch = url.searchParams.get("batch") ?? "";
  const testId = url.searchParams.get("test") ?? "";
  if (!reportId || !batch || !testId) {
    return Response.json({ error: "Choose a batch and a test." }, { status: 400 });
  }
  const panel = (panels as Record<string, Panel>)[`${reportId}|${batch}|${testId}`];
  if (!panel) {
    return Response.json({ error: "That test is not on this certificate." }, { status: 404 });
  }
  return Response.json(panel);
}
