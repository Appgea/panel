import { moduleGet, modulePost } from "./modules";

type Counts = { views: number; checkouts: number; purchases: number };
type Trial = {
  app: string; experiment: string; variant: string; audience: string;
  percent: number; expires: number; expired: boolean; enabled: number;
  groups: Counts[]; note: string;
};
type Report = { trials: Trial[] };
const url = "/m/revenuecat/trials";

function control(title: string, run: () => void): HTMLButtonElement {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "rc-secondary";
  button.textContent = title;
  button.onclick = run;
  return button;
}

export function offerTrials(path: string): HTMLElement {
  const panel = document.createElement("details");
  panel.className = "rc-trials";
  panel.innerHTML = `
    <summary>Paywall experiments <small>Local preview</small></summary>
    <p>Compare a built-in layout with the standard paywall. Prices and billing stay with the store.</p>
    <form>
      <label>App ID<input name="app" required maxlength="48" pattern="[a-z0-9_\\-]+" placeholder="pisti"></label>
      <label>Experiment<input name="experiment" required maxlength="48" pattern="[a-z0-9_\\-]+" placeholder="benefits-1"></label>
      <label>Alternative<input name="variant" required list="rc-variants" pattern="[a-zA-Z][a-zA-Z0-9_]{0,31}" value="adFree"></label>
      <datalist id="rc-variants"><option value="adFree">Ad-free first</option><option value="tables">Table colors first</option></datalist>
      <label>Audience<select name="audience"><option value="all">Everyone</option><option value="new">New players</option><option value="returning">Returning players</option></select></label>
      <label>Alternative share %<input type="number" name="percent" min="1" max="99" required value="50"></label>
      <label>Duration in days<input type="number" name="days" min="1" max="90" required value="14"></label>
      <button class="rc-secondary" type="submit">Start locally</button>
    </form>
    <p role="status"></p><div class="rc-trial-list"></div>
    <p>Counts come from app events. Only completed purchase flows count. Check store reports for revenue.</p>`;
  const form = panel.querySelector("form")!;
  const app = form.elements.namedItem("app") as HTMLInputElement;
  app.value = (path.split(/[\\/]/).filter(Boolean).pop() || "").toLowerCase()
    .replace(/-kural$/, "").replace(/[^a-z0-9_-]/g, "-").slice(0, 48);
  const list = panel.querySelector<HTMLElement>(".rc-trial-list")!;
  const status = panel.querySelector<HTMLElement>("[role=status]")!;
  let busy = false;

  function show(row: Trial) {
    const section = document.createElement("section");
    const title = document.createElement("strong");
    title.textContent = `${row.app} · ${row.experiment}`;
    const settings = document.createElement("span");
    const end = new Date(row.expires * 1000).toLocaleDateString();
    settings.textContent = `${row.percent}% ${row.variant} · ${row.audience} · ${row.expired ? "Ended" : row.enabled ? "Ends" : "Paused · ends"} ${end}`;
    section.append(title, settings);
    for (const [index, counts] of row.groups.entries()) {
      const line = document.createElement("div");
      const rate = counts.views ? (100 * counts.purchases / counts.views).toFixed(1) + "%" : "—";
      const label = document.createElement("b");
      label.textContent = (index ? row.variant : "Standard") + "  " + rate;
      const stats = document.createElement("span");
      stats.textContent = `${counts.views} views · ${counts.checkouts} checkouts · ${counts.purchases} purchases`;
      line.append(label, stats);
      section.append(line);
    }
    const note = document.createElement("p");
    note.textContent = row.note;
    section.append(note);
    if (!row.expired) {
      const action = row.enabled ? "pause" : "use";
      section.append(control(row.enabled ? "Pause" : "Resume", () =>
        void refresh({ action, app: row.app, experiment: row.experiment })));
      section.append(control("Reuse for app above", () => {
        if (app.reportValidity() && app.value !== row.app) {
          void refresh({ action: "use", app: app.value, experiment: row.experiment });
        } else if (app.value === row.app) {
          status.textContent = "Enter a different app ID to share these settings.";
        }
      }));
    }
    list.append(section);
  }

  async function refresh(body?: object) {
    if (busy) return;
    busy = true;
    status.textContent = body ? "Saving…" : "Loading…";
    try {
      const report = body ? await modulePost<Report>(url, body) : await moduleGet<Report>(url);
      list.replaceChildren();
      report.trials.forEach(show);
      status.textContent = report.trials.length ? "One active experiment per app. Resume a previous one to switch back." : "No local experiments yet.";
    } catch (error) {
      let message = String(error);
      try { message = JSON.parse(message).error || message; } catch { /* plain text */ }
      status.textContent = message;
    } finally { busy = false; }
  }

  form.onsubmit = (event) => {
    event.preventDefault();
    const data = Object.fromEntries(new FormData(form));
    void refresh({ ...data, action: "create", days: Number(data.days), percent: Number(data.percent) });
  };
  panel.ontoggle = () => { if (panel.open) void refresh(); };
  form.append(control("Refresh results", () => void refresh()));
  return panel;
}
