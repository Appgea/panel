import { invoke } from "@tauri-apps/api/core";

export function notice(label: string, undo?: () => void, expire?: () => void): void {
  let stack = document.querySelector<HTMLElement>(".workspace-notices");
  if (!stack) {
    stack = document.createElement("div");
    stack.className = "workspace-notices";
    stack.role = "status";
    document.body.append(stack);
  }
  const bar = document.createElement("div");
  bar.textContent = label;
  const timer = window.setTimeout(() => { bar.remove(); expire?.(); }, undo ? 12000 : 4500);
  if (undo) {
    const button = document.createElement("button");
    button.textContent = "Undo";
    button.onclick = () => { window.clearTimeout(timer); bar.remove(); undo(); };
    bar.append(button);
  }
  stack.append(bar);
}

export function studio(project?: string, diagnostic?: {file: string; line: number; column: number}): void {
  void invoke("open_studio", { project, ...diagnostic }).catch(error => notice(String(error)));
}

export function firstDiagnostic(log: string) {
  let warning = false;
  let fallback = null;
  let error = false;
  for (const raw of log.split("\n")) {
    const clean = raw.replace(/\x1b\[[0-9;]*m/g, "").trim();
    if (/^warning\b/i.test(clean)) { warning = true; error = false; continue; }
    if (/^(?:error\b|e:)/i.test(clean)) { warning = false; error = true; }
    if (warning && clean.startsWith("-->")) { warning = false; continue; }
    const line = clean.replace(/^(?:-->\s*|error:\s*|e:\s*|file:\/\/)+/i, "");
    if (/\bwarning[:\s]/i.test(line)) continue;
    const match = /^(.*?\.(?:rs|kr|swift|m|mm|c|cpp|h|kt|dart|tsx?|jsx?|py|java|go|cs)):(\d+)(?::(\d+))?(?:[:\s]|$)/i.exec(line);
    if (!match || !Number(match[2])) continue;
    const location = {file: match[1], line: Number(match[2]), column: Number(match[3]) || 1};
    if (error || /:\s*(?:fatal )?error\b/i.test(line)) return location;
    fallback ??= location;
  }
  return fallback;
}

type Row = {project:string; name:string; currency:string; now:number; prev:number; at:number};

export function proceeds(open: (id:string) => void): HTMLElement {
  const box = document.createElement("section");
  box.className = "workspace-money";
  box.hidden = true;
  void invoke<Row[]>("cached_proceeds").then(rows => {
    const changes = rows.filter(r => Math.abs(r.now - r.prev) >= .01)
      .sort((a,b) => a.currency.localeCompare(b.currency) || Math.abs(b.now-b.prev)-Math.abs(a.now-a.prev));
    if (!changes.length) return;
    const label = document.createElement("strong");
    label.textContent = "28-day proceeds";
    const note = document.createElement("small");
    note.textContent = "RevenueCat · vs prior 28 days · partial last day · excludes ads";
    box.append(label,note);
    const list = document.createElement("div");
    for (const row of changes) {
      const button = document.createElement("button");
      const delta = row.now - row.prev;
      const money = new Intl.NumberFormat(undefined,{style:"currency",currency:row.currency});
      const date = new Date(row.at).toLocaleDateString(undefined,{month:"short",day:"numeric",year:"numeric"});
      const amount = document.createElement("b");
      amount.textContent = (delta > 0 ? "+" : "") + money.format(delta);
      amount.className = delta > 0 ? "gain" : "loss";
      const detail = document.createElement("small");
      detail.textContent = money.format(row.now) + " · cached " + date;
      button.append(row.name,amount,detail);
      button.title = "Previous " + money.format(row.prev) + " · Open RevenueCat";
      button.onclick = () => open(row.project);
      list.append(button);
    }
    box.append(list);
    box.hidden = false;
  }).catch(() => undefined);
  return box;
}

// Save each scrollable panel independently. Never force a user back down after they scroll.
export function rememberScroll(scope: string, context: () => string): (screen: HTMLElement) => void {
  const key = (node: HTMLElement) => [scope,context(),node.id || node.classList[0]].join("/");
  let timer = 0;
  const pending = new Map<string,number>();
  const flush = () => {
    pending.forEach((value,k) => localStorage.setItem(k,String(value)));
    pending.clear();
  };
  window.addEventListener("pagehide",flush);
  document.addEventListener("scroll", event => {
    const el = event.target;
    if (!(el instanceof HTMLElement) || !el.matches(".home,.project-list,.ib-feed,.fl-body,.live-main,.live-side,.run,.terminals,.dash,.history") || !el.clientHeight) return;
    pending.set(key(el),el.scrollTop);
    window.clearTimeout(timer);
    timer = window.setTimeout(flush,150);
  },true);
  return screen => {
    flush();
    requestAnimationFrame(() => {
      for (const el of [screen,...screen.querySelectorAll<HTMLElement>(".fl-body,.live-main,.live-side,.ib-feed")]) {
        const saved = localStorage.getItem(key(el));
        if (saved && el.clientHeight) el.scrollTop = Number(saved);
      }
    });
  };
}
