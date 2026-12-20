import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import "./pocket.css";

type Session = {
  id: string;
  instance: string;
  project: string;
  kind: string;
  title: string;
  quietMs: number;
  asking: boolean;
  status: string | null;
  detail: string | null;
  lastPrompt: string;
  lastText: string;
};
type Option = { id: string; title: string; desc?: string };
type Ask = { qid: string; session: string; project: string; spec: Record<string, unknown>; at: number };
type Pc = { upHours: number | null; freeGb: number | null; vault: string; fleet: boolean; fleetControl: boolean };
type State = { sessions: Session[]; asks: Ask[]; pc: Pc };
type Report = {
  id: string;
  at: number;
  project: string | null;
  title: string | null;
  text: string | null;
  outcome: string | null;
  images: number;
  captions: (string | null)[] | null;
};
type Tail = { total: number; reset: boolean; data: string; cols: number; rows: number; quietMs: number };
type Tab = "sessions" | "inbox" | "pc";

const ENGINE_NAMES: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  grok: "Grok",
  kosu: "kosu",
  kimi: "Kimi",
  glm: "GLM",
  opencode: "opencode",
  "opencode-kimi-k3": "Kimi K3",
  "opencode-deepseek-v4-flash": "DeepSeek Flash",
  dshline: "DeepSeek",
  shell: "Shell",
  task: "Task",
};

const root = document.getElementById("pocket")!;
let tab: Tab = "sessions";
let state: State | null = null;
let openSession: string | null = null;
let stopFollow: (() => void) | null = null;
let problem = "";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: { class?: string; text?: string; onclick?: () => void } = {},
  ...children: (Node | string | null | false)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (props.class) node.className = props.class;
  if (props.text !== undefined) node.textContent = props.text;
  if (props.onclick) node.addEventListener("click", props.onclick);
  for (const child of children) if (child) node.append(child);
  return node;
}

async function api<T>(path: string, body?: unknown): Promise<T> {
  const response = await fetch(`/api/${path}`, {
    method: body === undefined ? "GET" : "POST",
    headers: body === undefined ? {} : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (response.status === 403) throw new Error("This Tailscale login is not allowed in Pocket.");
  const value = (await response.json()) as T & { error?: string };
  if (value && typeof value === "object" && "error" in value && value.error) throw new Error(value.error);
  return value;
}

function ago(ms: number): string {
  const minutes = Math.floor(ms / 60000);
  if (minutes < 1) return "now";
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 48) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

function engine(kind: string): string {
  return ENGINE_NAMES[kind] ?? kind;
}

function sessionState(session: Session): { label: string; tone: string } {
  if (session.asking || session.status === "waiting") return { label: "Needs you", tone: "warn" };
  if (session.quietMs < 4000) return { label: "Working", tone: "ok" };
  if (session.status === "done") return { label: `Done ${ago(session.quietMs)} ago`, tone: "dim" };
  return { label: `Idle ${ago(session.quietMs)}`, tone: "dim" };
}

function toast(message: string): void {
  const note = el("div", { class: "toast", text: message });
  document.body.append(note);
  setTimeout(() => note.remove(), 3200);
}

async function refresh(): Promise<void> {
  try {
    state = await api<State>("state");
    problem = "";
  } catch (error) {
    problem = (error as Error).message;
  }
  if (!openSession) render();
}

function render(): void {
  if (openSession) return;
  root.replaceChildren(header(), body(), tabs());
}

function header(): HTMLElement {
  const titles: Record<Tab, string> = { sessions: "Sessions", inbox: "Inbox", pc: "PC" };
  return el(
    "header",
    { class: "bar" },
    el("h1", { text: titles[tab] }),
    tab === "sessions" ? el("button", { class: "primary small", text: "New", onclick: () => newSheet() }) : null,
  );
}

function tabs(): HTMLElement {
  const asks = state?.asks.length ?? 0;
  const button = (name: Tab, label: string, badge = 0) =>
    el(
      "button",
      { class: tab === name ? "on" : "", onclick: () => switchTab(name) },
      el("span", { text: label }),
      badge ? el("b", { text: String(badge) }) : null,
    );
  return el("nav", { class: "tabs" }, button("sessions", "Sessions", asks), button("inbox", "Inbox"), button("pc", "PC"));
}

function switchTab(next: Tab): void {
  tab = next;
  render();
  if (next === "inbox") void loadInbox();
}

function body(): HTMLElement {
  const main = el("main", { class: "scroll" });
  if (problem) main.append(el("p", { class: "problem", text: problem }));
  if (!state) {
    main.append(el("p", { class: "empty", text: "Reaching the PC…" }));
    return main;
  }
  if (tab === "sessions") fillSessions(main, state);
  if (tab === "pc") fillPc(main, state);
  if (tab === "inbox") main.append(el("div", { class: "inbox" }, el("p", { class: "empty", text: "Loading reports…" })));
  return main;
}

function fillSessions(main: HTMLElement, current: State): void {
  for (const ask of current.asks) main.append(askCard(ask, current));
  if (!current.sessions.length) {
    main.append(el("p", { class: "empty", text: "No sessions are open in Panel. Tap New to start one." }));
    return;
  }
  const order = [...current.sessions].sort((a, b) => rank(a) - rank(b) || a.quietMs - b.quietMs);
  for (const session of order) {
    const { label, tone } = sessionState(session);
    main.append(
      el(
        "button",
        { class: "row", onclick: () => follow(session) },
        el(
          "div",
          { class: "row-top" },
          el("span", { class: "chip", text: engine(session.kind) }),
          el("span", { class: "place", text: session.project }),
          el("span", { class: `state ${tone}`, text: label }),
        ),
        el("div", { class: "row-title", text: session.title || session.project }),
        said(session),
      ),
    );
  }
}

function oneLine(text: string, max: number): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

function said(session: Session): HTMLElement {
  const box = el("div", { class: "said" });
  const reply = session.status === "working" || session.status === "waiting" ? session.detail : null;
  if (reply) box.append(el("div", { class: "said-agent", text: oneLine(reply, 160) }));
  else if (session.lastText) box.append(el("div", { class: "said-agent", text: oneLine(session.lastText, 160) }));
  if (session.lastPrompt) box.append(el("div", { class: "said-you", text: `You: ${oneLine(session.lastPrompt, 100)}` }));
  if (!box.childElementCount) box.append(el("div", { class: "said-you", text: "Nothing said yet" }));
  return box;
}

function rank(session: Session): number {
  const { tone } = sessionState(session);
  return tone === "warn" ? 0 : tone === "ok" ? 1 : 2;
}

function askCard(ask: Ask, current: State): HTMLElement {
  const spec = ask.spec;
  const text = String(spec.ask ?? spec.prompt ?? spec.action ?? "An agent asks you something");
  const session = current.sessions.find((candidate) => candidate.instance === ask.session);
  const card = el(
    "section",
    { class: "ask" },
    el("div", { class: "ask-from", text: `${ask.project}${session ? ` · ${session.title}` : ""}` }),
    el("div", { class: "ask-text", text }),
  );
  if (spec.why) card.append(el("div", { class: "ask-why", text: String(spec.why) }));
  if (spec.detail) card.append(el("div", { class: "ask-why", text: String(spec.detail) }));
  const send = async (value: unknown) => {
    try {
      await api("answer", { qid: ask.qid, value });
      toast("Answered");
      await refresh();
    } catch (error) {
      toast((error as Error).message);
    }
  };
  const actions = el("div", { class: "ask-actions" });
  const kind = String(spec.kind ?? (spec.options ? "pick" : "text"));
  const options = ((spec.options as unknown[]) ?? []).map((option) =>
    typeof option === "string" ? { id: option, title: option } : (option as Option),
  );
  if ((kind === "pick" || kind === "choice") && options.length) {
    for (const option of options) {
      const recommended = option.id === spec.rec;
      actions.append(
        el("button", { class: recommended ? "primary" : "", text: option.title, onclick: () => send({ id: option.id }) }),
      );
    }
  } else if (kind === "multi" && options.length) {
    const chosen = new Set<string>((spec.rec as string[]) ?? []);
    for (const option of options) {
      const button = el("button", { class: chosen.has(option.id) ? "picked" : "", text: option.title });
      button.addEventListener("click", () => {
        if (chosen.has(option.id)) chosen.delete(option.id);
        else chosen.add(option.id);
        button.className = chosen.has(option.id) ? "picked" : "";
      });
      actions.append(button);
    }
    actions.append(el("button", { class: "primary", text: "Send", onclick: () => send({ ids: [...chosen] }) }));
  } else if (kind === "tier" && Array.isArray(spec.tiers)) {
    for (const tier of spec.tiers as string[]) {
      actions.append(el("button", { class: tier === spec.rec ? "primary" : "", text: tier, onclick: () => send({ tier }) }));
    }
  } else if (kind === "confirm") {
    actions.append(
      el("button", { class: spec.danger ? "danger" : "primary", text: "Yes", onclick: () => send({ confirmed: true }) }),
      el("button", { text: "No", onclick: () => send({ confirmed: false }) }),
    );
  } else if (kind === "text" || kind === "prompt") {
    const box = el("textarea", { class: "field" });
    box.value = String(spec.draft ?? "");
    box.rows = 3;
    card.append(box);
    actions.append(el("button", { class: "primary", text: "Send", onclick: () => send({ text: box.value }) }));
  } else {
    card.append(el("div", { class: "ask-why", text: "This kind of question needs the PC screen." }));
  }
  actions.append(el("button", { class: "quiet", text: "Skip", onclick: () => send({ skipped: true }) }));
  card.append(actions);
  return card;
}

function fillPc(main: HTMLElement, current: State): void {
  const pc = current.pc;
  const line = (label: string, value: string, tone = "") =>
    el("div", { class: "fact" }, el("span", { text: label }), el("strong", { class: tone, text: value }));
  main.append(
    el(
      "section",
      { class: "card" },
      line("Up", pc.upHours === null ? "unknown" : `${pc.upHours} h`),
      line("Free disk", pc.freeGb === null ? "unknown" : `${pc.freeGb} GB`),
      line("Vault", pc.vault, pc.vault === "locked" ? "warn" : "ok"),
      line("Open sessions", String(current.sessions.length)),
      line("Waiting questions", String(current.asks.length), current.asks.length ? "warn" : ""),
    ),
  );
  if (pc.vault === "locked") {
    main.append(el("p", { class: "hint", text: "The vault locks on restart. Unlock it from the Mac with pc unlock." }));
  }
  if (pc.fleetControl) {
    const toggle = el("button", {
      class: pc.fleet ? "danger" : "primary",
      text: pc.fleet ? "Stop the fleet" : "Start the fleet",
      onclick: async () => {
        toggle.disabled = true;
        try {
          await api("fleet", { on: !pc.fleet });
          toast(pc.fleet ? "Stopping the fleet" : "Starting the fleet");
          setTimeout(refresh, 4000);
        } catch (error) {
          toast((error as Error).message);
          toggle.disabled = false;
        }
      },
    });
    main.append(
      el("section", { class: "card" }, line("Board fleet", pc.fleet ? "on" : "off", pc.fleet ? "ok" : ""), toggle),
    );
  }
}

async function loadInbox(): Promise<void> {
  let reports: Report[];
  try {
    reports = await api<Report[]>("inbox");
  } catch (error) {
    toast((error as Error).message);
    return;
  }
  const holder = root.querySelector(".inbox");
  if (!holder || tab !== "inbox") return;
  holder.replaceChildren();
  if (!reports.length) holder.append(el("p", { class: "empty", text: "No reports in the last month." }));
  const now = Date.now();
  for (const report of reports) {
    const card = el(
      "article",
      { class: "card report" },
      el(
        "div",
        { class: "row-top" },
        el("span", { class: "chip", text: report.project ?? "" }),
        report.outcome ? el("span", { class: `state ${outcomeTone(report.outcome)}`, text: report.outcome.replace("_", " ") }) : null,
        el("span", { class: "when", text: ago(now - report.at) }),
      ),
      el("h2", { text: report.title ?? "Report" }),
      report.text ? el("p", { text: report.text }) : null,
    );
    for (let index = 0; index < report.images; index++) {
      const image = el("img");
      image.loading = "lazy";
      image.src = `/api/media/${encodeURIComponent(report.id)}/${index}`;
      image.alt = report.captions?.[index] ?? "";
      image.addEventListener("error", () => image.remove());
      image.addEventListener("click", () => window.open(image.src, "_blank"));
      card.append(image);
    }
    holder.append(card);
  }
}

function outcomeTone(outcome: string): string {
  if (outcome === "done") return "ok";
  if (outcome === "blocked" || outcome === "needs_decision") return "warn";
  return "dim";
}

async function newSheet(): Promise<void> {
  let catalog: { projects: { id: string; name: string }[]; kinds: string[]; main: string };
  try {
    catalog = await api("projects");
  } catch (error) {
    toast((error as Error).message);
    return;
  }
  let kind = "claude";
  const project = el("select", { class: "field" });
  project.append(new Option("Main folder", catalog.main));
  for (const entry of [...catalog.projects].sort((a, b) => a.name.localeCompare(b.name))) {
    project.append(new Option(entry.name, entry.id));
  }
  const kinds = el("div", { class: "chips" });
  const paintKinds = () => {
    kinds.replaceChildren(
      ...catalog.kinds.map((name) =>
        el("button", {
          class: name === kind ? "picked" : "",
          text: engine(name),
          onclick: () => {
            kind = name;
            paintKinds();
          },
        }),
      ),
    );
  };
  paintKinds();
  const prompt = el("textarea", { class: "field" });
  prompt.rows = 5;
  prompt.placeholder = "First prompt, optional";
  const title = el("input", { class: "field" });
  title.placeholder = "Tab title, optional";
  const sheet = el("div", { class: "sheet" });
  const close = () => sheet.remove();
  const start = el("button", {
    class: "primary",
    text: "Start",
    onclick: async () => {
      start.disabled = true;
      try {
        await api("open", {
          project: project.value,
          kind,
          prompt: prompt.value.trim() || undefined,
          title: title.value.trim() || undefined,
        });
        close();
        toast(`${engine(kind)} started`);
        setTimeout(refresh, 1200);
      } catch (error) {
        toast((error as Error).message);
        start.disabled = false;
      }
    },
  });
  sheet.append(
    el(
      "div",
      { class: "sheet-body" },
      el("header", { class: "bar" }, el("h1", { text: "New session" }), el("button", { class: "quiet small", text: "Cancel", onclick: close })),
      el("label", { text: "Project" }),
      project,
      el("label", { text: "Engine" }),
      kinds,
      el("label", { text: "Prompt" }),
      prompt,
      title,
      start,
    ),
  );
  document.body.append(sheet);
}

const KEYS: [string, string][] = [
  ["Enter", "\r"],
  ["Esc", "\x1b"],
  ["1", "1"],
  ["2", "2"],
  ["3", "3"],
  ["↑", "\x1b[A"],
  ["↓", "\x1b[B"],
  ["Tab", "\t"],
  ["⇧Tab", "\x1b[Z"],
  ["y", "y"],
  ["n", "n"],
  ["Ctrl C", "\x03"],
];

function follow(session: Session): void {
  openSession = session.id;
  const term = new Terminal({ scrollback: 3000, convertEol: false, disableStdin: true, fontSize: 12 });
  const host = el("div", { class: "xterm-host" });
  const text = el("pre", { class: "screen-text" });
  const view = el("div", { class: "screen" }, text, host);
  const release = () =>
    fetch("/api/release", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id: session.id }),
      keepalive: true,
    }).catch(() => undefined);
  let fitted = "";
  const fitToPhone = async () => {
    const probe = el("span", { class: "screen-text probe", text: "M".repeat(100) });
    view.append(probe);
    const charWidth = probe.getBoundingClientRect().width / 100;
    const lineHeight = probe.getBoundingClientRect().height;
    probe.remove();
    if (!charWidth || !lineHeight) return;
    const cols = Math.max(20, Math.floor((view.clientWidth - 24) / charWidth));
    const rows = Math.max(12, Math.floor((view.clientHeight - 20) / lineHeight));
    const want = `${cols}x${rows}`;
    if (want === fitted) return;
    fitted = want;
    try {
      await api("fit", { id: session.id, cols, rows });
    } catch (error) {
      toast((error as Error).message);
    }
  };
  const onHidden = () => {
    if (document.hidden) {
      fitted = "";
      void release();
    } else {
      void fitToPhone();
    }
  };
  const close = () => {
    stopFollow?.();
    stopFollow = null;
    openSession = null;
    document.removeEventListener("visibilitychange", onHidden);
    void release();
    term.dispose();
    render();
    void refresh();
  };
  const send = async (data: string) => {
    try {
      await api("input", { id: session.id, text: data });
      setTimeout(poll, 150);
    } catch (error) {
      toast((error as Error).message);
    }
  };
  const box = el("textarea", { class: "field compose" });
  box.rows = 1;
  box.placeholder = `Message ${engine(session.kind)}`;
  box.addEventListener("input", () => {
    box.rows = Math.min(6, Math.max(1, box.value.split("\n").length));
  });
  const submit = async () => {
    const value = box.value;
    if (!value.trim()) return send("\r");
    box.value = "";
    box.rows = 1;
    await send(value.includes("\n") ? `\x1b[200~${value}\x1b[201~` : value);
    setTimeout(() => void send("\r"), 120);
  };
  root.replaceChildren(
    el(
      "header",
      { class: "bar" },
      el("button", { class: "quiet small", text: "‹ Back", onclick: close }),
      el(
        "div",
        { class: "bar-title" },
        el("strong", { text: session.title || session.project }),
        el("span", { text: `${engine(session.kind)} · ${session.project}` }),
      ),
    ),
    view,
    el(
      "footer",
      { class: "compose-bar" },
      el("div", { class: "keys" }, ...KEYS.map(([label, data]) => el("button", { text: label, onclick: () => void send(data) }))),
      el("div", { class: "compose-row" }, box, el("button", { class: "primary", text: "Send", onclick: () => void submit() })),
    ),
  );
  term.open(host);

  let total = 0;
  let size = "";
  let timer = 0;
  let painted = 0;
  let stuckToBottom = true;
  view.addEventListener("scroll", () => {
    stuckToBottom = view.scrollTop + view.clientHeight >= view.scrollHeight - 40;
  });
  const paint = () => {
    text.textContent = reflow(term);
    if (stuckToBottom) view.scrollTop = view.scrollHeight;
  };
  const poll = async () => {
    if (openSession !== session.id) return;
    try {
      const tail = await api<Tail>(`screen/${encodeURIComponent(session.id)}/${total}`);
      const nextSize = `${tail.cols}x${tail.rows}`;
      if (nextSize !== size) {
        size = nextSize;
        term.resize(tail.cols, tail.rows);
      }
      if (tail.reset) term.reset();
      total = tail.total;
      if (tail.data || tail.reset) {
        term.write(tail.data, () => {
          const now = Date.now();
          if (now - painted > 200) {
            painted = now;
            paint();
          } else {
            setTimeout(paint, 220);
          }
        });
      }
    } catch (error) {
      toast((error as Error).message);
      if ((error as Error).message.includes("ended")) close();
    }
  };
  document.addEventListener("visibilitychange", onHidden);
  void fitToPhone().then(() => setTimeout(poll, 300));
  timer = window.setInterval(() => {
    if (!document.hidden) void poll();
  }, 800);
  let lastWidth = view.clientWidth;
  const onResize = () => {
    if (view.clientWidth === lastWidth) return;
    lastWidth = view.clientWidth;
    fitted = "";
    void fitToPhone();
  };
  window.addEventListener("resize", onResize);
  stopFollow = () => {
    window.clearInterval(timer);
    window.removeEventListener("resize", onResize);
  };
}

function reflow(term: Terminal): string {
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let index = 0; index < buffer.length; index++) {
    const line = buffer.getLine(index);
    if (!line) continue;
    const raw = line.translateToString(true);
    const content = /^\s*[─━═-]{16,}\s*$/.test(raw) ? "─".repeat(Math.min(raw.trim().length, term.cols)) : raw;
    if (line.isWrapped && lines.length) lines[lines.length - 1] += content;
    else lines.push(content);
  }
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  return lines.slice(-600).join("\n");
}

render();
void refresh();
window.setInterval(() => {
  if (!document.hidden && !openSession) void refresh();
}, 3000);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden && !openSession) void refresh();
});
