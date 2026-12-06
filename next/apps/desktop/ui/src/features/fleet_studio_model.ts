export type StudioSlowSin = { app: string; cmd: string; count: number; avg_s: number };
export type StudioSpeed = {
  free_gb?: number;
  floor_gb?: number;
  pressure?: boolean;
  wtslot_slots?: number;
  checkcache?: { entries: number; hits: number; saved_s: number };
  sccache?: string;
  ccache?: string;
  top_slow_sins?: StudioSlowSin[];
  error?: string;
};
export type StudioShot = { rel: string; label: string };
export type StudioApp = {
  key: string;
  name: string;
  path: string;
  pricing: { tags: string[]; prices: string[]; monetized: boolean };
  shots: StudioShot[];
  reference: string;
  hasForms: boolean;
};
export type StudioData = {
  speed?: StudioSpeed;
  apps?: StudioApp[];
  generatedAt?: string;
  error?: string;
};
export type PreflightResult = {
  ok: boolean;
  l10nChecked: number;
  issues: { kind: string; file: string; msg: string }[];
  warnings: { kind: string; file: string; msg: string }[];
  error?: string;
};
export type FormDraftResult = {
  app: string;
  rows: { store: string; field: string; value: string; source: string }[];
  error?: string;
};
export type StudioFilter = "all" | "monetized" | "shots" | "forms";

export function filterApps(apps: StudioApp[], filter: StudioFilter, query: string): StudioApp[] {
  const q = query.trim().toLowerCase();
  return apps.filter((a) => {
    if (filter === "monetized" && !a.pricing.monetized) return false;
    if (filter === "shots" && a.shots.length === 0) return false;
    if (filter === "forms" && !a.hasForms) return false;
    if (!q) return true;
    return (
      a.name.toLowerCase().includes(q) ||
      a.key.toLowerCase().includes(q) ||
      a.pricing.tags.some((t) => t.toLowerCase().includes(q)) ||
      a.pricing.prices.some((p) => p.toLowerCase().includes(q))
    );
  });
}

export function formatPricing(pricing: StudioApp["pricing"]): string {
  const parts: string[] = [];
  if (pricing.tags.length) parts.push(pricing.tags.join(" · "));
  if (pricing.prices.length) parts.push(pricing.prices.join(" / "));
  return parts.length ? parts.join("  —  ") : "Free / no store prices scanned";
}

export function formatFormCopy(draft: FormDraftResult): string {
  return draft.rows.map((r) => `[${r.store}] ${r.field}: ${r.value}`).join("\n");
}
