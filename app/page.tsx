import { LabDesk } from "@/components/LabDesk";
import catalog from "@/data/catalog.json";
import type { Catalog } from "@/lib/types";

export default function Page() {
  return <LabDesk catalog={catalog as Catalog} />;
}
