import { errorText } from "../errors";
import { schemeOrigin } from "../project-assets";
import {
  filterApps,
  formatFormCopy,
  formatPricing,
  type FormDraftResult,
  type PreflightResult,
  type StudioApp,
  type StudioData,
  type StudioFilter,
  type StudioShot,
} from "./fleet_studio_model";
import "./fleet_studio.css";

export type { FormDraftResult, PreflightResult, StudioApp, StudioData, StudioFilter, StudioShot };
export type StudioEvents = {
  load(fresh?: boolean): Promise<StudioData>;
  preflight(key: string, path: string): Promise<PreflightResult>;
  forms(key: string, path: string): Promise<FormDraftResult>;
  openFile(path: string, line?: number): void;
};
export type StudioHandle = { open(): void; close(): void; dispose(): void };

const h = <K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] => {
  const el = document.createElement(tag);
  if (cls) el.className = cls;
  if (text) el.textContent = text;
  return el;
};

export function mountStudio(root: HTMLElement, events: StudioEvents): StudioHandle {
  root.className = "fl-studio";
  root.replaceChildren();

  let data: StudioData | null = null;
  let filter: StudioFilter = "all";
  let query = "";
  let busy = false;
  const preflightState = new Map<string, { loading?: boolean; result?: PreflightResult }>();

  const topbar = h("div", "fs-topbar");
  const titleWrap = h("div", "fs-title-wrap");
  titleWrap.append(h("h2", "fs-section-title", "Machine & Cache Health"));
  const stamp = h("span", "fs-stamp", "");
  titleWrap.append(stamp);
  const refreshBtn = h("button", "fs-btn", "Refresh");
  refreshBtn.type = "button";
  refreshBtn.addEventListener("click", () => void load(true));
  topbar.append(titleWrap, refreshBtn);

  const metrics = h("div", "fs-metrics");
  const sinsWrap = h("div", "fs-sins");
  sinsWrap.hidden = true;

  const studioHead = h("div", "fs-studio-head");
  studioHead.append(h("h2", "fs-section-title", "Portfolio Paywalls, Pricing & Preflight"));
  const controls = h("div", "fs-controls");
  const filters = h("div", "fs-filters");
  filters.setAttribute("role", "tablist");
  const filterDefs: readonly [StudioFilter, string][] = [
    ["all", "All"],
    ["monetized", "Monetized"],
    ["shots", "With shots"],
    ["forms", "Store forms"],
  ];
  const filterButtons = filterDefs.map(([id, label]) => {
    const b = h("button", "fs-chip", label);
    b.type = "button";
    b.setAttribute("role", "tab");
    b.addEventListener("click", () => {
      filter = id;
      paintApps();
    });
    filters.append(b);
    return [id, b] as const;
  });
  const search = document.createElement("input");
  search.className = "fs-search";
  search.type = "search";
  search.placeholder = "Filter apps or prices…";
  search.addEventListener("input", () => {
    query = search.value;
    paintApps();
  });
  controls.append(filters, search);
  studioHead.append(controls);

  const list = h("div", "fs-list");
  const errorBox = h("p", "fs-error");
  errorBox.hidden = true;

  // Floating overlay for full screenshot preview or store-form answers
  const overlay = h("div", "fs-overlay");
  overlay.hidden = true;
  const dialog = h("div", "fs-dialog");
  dialog.setAttribute("role", "dialog");
  overlay.append(dialog);
  overlay.addEventListener("click", (e) => {
    if (e.target === overlay) closeDialog();
  });

  const onKeyDown = (e: KeyboardEvent): void => {
    if (e.key === "Escape" && !overlay.hidden) closeDialog();
  };
  document.addEventListener("keydown", onKeyDown);

  root.append(errorBox, topbar, metrics, sinsWrap, studioHead, list, overlay);

  function closeDialog(): void {
    overlay.hidden = true;
    dialog.replaceChildren();
  }

  function openShotPreview(appName: string, shot: StudioShot): void {
    dialog.replaceChildren();
    const head = h("div", "fs-dialog-head");
    head.append(h("h3", "", `${appName} — ${shot.label}`));
    const close = h("button", "fs-btn", "Close");
    close.type = "button";
    close.addEventListener("click", closeDialog);
    head.append(close);
    const img = document.createElement("img");
    img.className = "fs-preview-img";
    img.src = `${schemeOrigin("module")}/m/fleet/shot?p=${encodeURIComponent(shot.rel)}`;
    img.alt = `${appName} ${shot.label}`;
    dialog.append(head, img);
    overlay.hidden = false;
  }

  async function openFormsDrawer(app: StudioApp): Promise<void> {
    dialog.replaceChildren();
    const head = h("div", "fs-dialog-head");
    head.append(h("h3", "", `${app.name} Store Forms`));
    const headActions = h("div", "fs-dialog-actions");
    const close = h("button", "fs-btn", "Close");
    close.type = "button";
    close.addEventListener("click", closeDialog);
    headActions.append(close);
    head.append(headActions);
    const body = h("div", "fs-dialog-body", "Reading store metadata and privacy files…");
    dialog.append(head, body);
    overlay.hidden = false;

    try {
      const draft = await events.forms(app.key, app.path);
      body.replaceChildren();
      if (draft.error) {
        body.append(h("p", "fs-muted", draft.error));
        return;
      }
      if (!draft.rows.length) {
        body.append(h("p", "fs-muted", "No Data Safety CSV, App Privacy JSON, or Info.plist usage descriptions found in this repo."));
        return;
      }
      const copyAll = h("button", "fs-btn is-primary", "Copy all answers");
      copyAll.type = "button";
      copyAll.addEventListener("click", () => {
        void navigator.clipboard?.writeText(formatFormCopy(draft));
        copyAll.textContent = "Copied";
        window.setTimeout(() => { copyAll.textContent = "Copy all answers"; }, 1400);
      });
      headActions.prepend(copyAll);
      for (const row of draft.rows) {
        const item = h("div", "fs-form-row");
        const meta = h("div", "fs-form-meta");
        meta.append(h("span", "fs-tag", row.store), h("strong", "", row.field));
        const val = h("div", "fs-form-val", row.value);
        const rowBtns = h("div", "fs-form-actions");
        const cp = h("button", "fs-link", "Copy");
        cp.type = "button";
        cp.addEventListener("click", () => {
          void navigator.clipboard?.writeText(row.value);
          cp.textContent = "Copied";
          window.setTimeout(() => { cp.textContent = "Copy"; }, 1200);
        });
        const openSrc = h("button", "fs-link", row.source);
        openSrc.type = "button";
        openSrc.addEventListener("click", () => {
          closeDialog();
          events.openFile(`${app.path}/${row.source}`);
        });
        rowBtns.append(cp, openSrc);
        item.append(meta, val, rowBtns);
        body.append(item);
      }
    } catch (err) {
      body.textContent = errorText(err, "could not read store form answers");
    }
  }

  async function runPreflight(app: StudioApp): Promise<void> {
    preflightState.set(app.key, { loading: true });
    paintApps();
    try {
      const result = await events.preflight(app.key, app.path);
      preflightState.set(app.key, { loading: false, result });
    } catch (err) {
      preflightState.set(app.key, {
        loading: false,
        result: { ok: false, l10nChecked: 0, issues: [{ kind: "error", file: ".", msg: errorText(err, "preflight failed") }], warnings: [] },
      });
    }
    paintApps();
  }

  function paintSpeed(): void {
    metrics.replaceChildren();
    sinsWrap.replaceChildren();
    const sp = data?.speed;
    if (!sp) {
      metrics.append(h("div", "fs-muted", "Loading machine telemetry…"));
      sinsWrap.hidden = true;
      return;
    }
    const free = sp.free_gb ?? 0;
    const floor = sp.floor_gb ?? 60;
    const diskTone = free < 35 ? "is-risk" : free < floor ? "is-warn" : "is-ok";
    const cc = sp.checkcache ?? { entries: 0, hits: 0, saved_s: 0 };

    const cards: [string, string, string, string][] = [
      ["Free disk", `${free} GB`, `Floor ${floor} GB`, diskTone],
      ["Parallel slots", `${sp.wtslot_slots ?? 0}`, "Capped APFS slots", ""],
      ["Check cache", `${cc.hits} hits`, `${cc.saved_s}s saved · ${cc.entries} cached`, cc.hits > 0 ? "is-ok" : ""],
      ["Rust sccache", sp.sccache || "idle", `C/C++ ccache: ${sp.ccache || "idle"}`, ""],
    ];
    for (const [label, value, sub, tone] of cards) {
      const cell = h("div", "fs-metric");
      cell.append(
        h("div", "fs-metric-label", label),
        h("div", `fs-metric-val ${tone}`.trim(), value),
        h("div", "fs-metric-sub", sub),
      );
      metrics.append(cell);
    }

    const sins = sp.top_slow_sins ?? [];
    sinsWrap.hidden = sins.length === 0;
    if (sins.length) {
      sinsWrap.append(h("div", "fs-sins-title", "Slowest recent commands"));
      const rowList = h("div", "fs-sins-list");
      for (const s of sins) {
        const row = h("div", "fs-sin-row");
        row.append(
          h("span", "fs-tag", s.app || "ops"),
          h("span", "fs-sin-stat", `${s.count}× · ${s.avg_s}s avg`),
          h("code", "fs-sin-cmd", s.cmd),
        );
        rowList.append(row);
      }
      sinsWrap.append(rowList);
    }
  }

  function paintApps(): void {
    for (const [id, b] of filterButtons) {
      b.classList.toggle("is-on", id === filter);
      b.setAttribute("aria-selected", String(id === filter));
    }
    list.replaceChildren();
    const apps = data?.apps ?? [];
    if (!data) {
      list.append(h("div", "fs-empty", "Scanning portfolio apps…"));
      return;
    }
    const visible = filterApps(apps, filter, query);
    if (!visible.length) {
      const empty = h("div", "fs-empty");
      empty.append(h("span", "", "No apps match this filter."));
      if (filter !== "all" || query) {
        const reset = h("button", "fs-link", "Show all apps");
        reset.type = "button";
        reset.addEventListener("click", () => {
          filter = "all";
          query = "";
          search.value = "";
          paintApps();
        });
        empty.append(" ", reset);
      }
      list.append(empty);
      return;
    }

    for (const app of visible) {
      const row = h("article", "fs-app-row");

      const thumbs = h("div", "fs-thumbs");
      if (app.shots.length) {
        for (const shot of app.shots) {
          const btn = h("button", "fs-thumb-btn");
          btn.type = "button";
          btn.title = `${app.name} — ${shot.label}`;
          const img = document.createElement("img");
          img.loading = "lazy";
          img.src = `${schemeOrigin("module")}/m/fleet/shot?p=${encodeURIComponent(shot.rel)}`;
          img.alt = shot.label;
          btn.append(img);
          btn.addEventListener("click", () => openShotPreview(app.name, shot));
          thumbs.append(btn);
        }
      } else {
        thumbs.append(h("div", "fs-thumb-empty", "No shots"));
      }

      const info = h("div", "fs-app-info");
      const nameRow = h("div", "fs-app-name-row");
      nameRow.append(h("h3", "fs-app-name", app.name));
      if (app.reference) {
        const refBtn = h("button", "fs-link", "Reference sheet");
        refBtn.type = "button";
        refBtn.addEventListener("click", () => events.openFile(app.reference));
        nameRow.append(refBtn);
      }
      info.append(nameRow, h("div", "fs-app-pricing", formatPricing(app.pricing)));

      const pf = preflightState.get(app.key);
      if (pf?.result) {
        const res = pf.result;
        const summary = h(
          "div",
          `fs-pf-summary ${res.ok ? "is-ok" : "is-risk"}`,
          res.ok
            ? `Preflight clean · ${res.l10nChecked} localization files checked${res.warnings.length ? ` · ${res.warnings.length} warnings` : ""}`
            : `Preflight found ${res.issues.length} issue${res.issues.length === 1 ? "" : "s"}`,
        );
        info.append(summary);
        if (res.issues.length || res.warnings.length) {
          const ul = h("ul", "fs-pf-list");
          for (const it of [...res.issues, ...res.warnings].slice(0, 8)) {
            const li = h("li", "");
            const fileBtn = h("button", "fs-link", it.file);
            fileBtn.type = "button";
            fileBtn.addEventListener("click", () => {
              const [rel, ln] = it.file.split(":");
              events.openFile(rel.startsWith("/") ? rel : `${app.path}/${rel}`, ln ? Number(ln) : undefined);
            });
            li.append(h("span", "fs-tag", it.kind), " ", fileBtn, ` — ${it.msg}`);
            ul.append(li);
          }
          info.append(ul);
        }
      }

      const act = h("div", "fs-app-actions");
      const pfBtn = h("button", "fs-btn", pf?.loading ? "Checking…" : "Run preflight");
      pfBtn.type = "button";
      pfBtn.disabled = Boolean(pf?.loading);
      pfBtn.addEventListener("click", () => void runPreflight(app));

      const formBtn = h("button", "fs-btn", "Store forms");
      formBtn.type = "button";
      formBtn.addEventListener("click", () => void openFormsDrawer(app));
      act.append(pfBtn, formBtn);

      row.append(thumbs, info, act);
      list.append(row);
    }
  }

  async function load(fresh = false): Promise<void> {
    if (busy) return;
    busy = true;
    refreshBtn.disabled = true;
    errorBox.hidden = true;
    try {
      const next = await events.load(fresh);
      if (next.error) {
        errorBox.textContent = next.error;
        errorBox.hidden = false;
      } else {
        data = next;
        stamp.textContent = next.generatedAt ? `Updated ${next.generatedAt}` : "";
      }
    } catch (err) {
      errorBox.textContent = errorText(err, "Speed & Studio could not load");
      errorBox.hidden = false;
    } finally {
      busy = false;
      refreshBtn.disabled = false;
      paintSpeed();
      paintApps();
    }
  }

  return {
    open() {
      void load(false);
    },
    close() {
      closeDialog();
    },
    dispose() {
      document.removeEventListener("keydown", onKeyDown);
      root.replaceChildren();
    },
  };
}
