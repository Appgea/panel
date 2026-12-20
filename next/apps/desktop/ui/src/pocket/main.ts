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
type Message = { at: string; mine: boolean; text: string };
type Tail = { total: number; reset: boolean; data: string; cols: number; rows: number; quietMs: number };
type Tab = "home" | "inbox" | "pc";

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
const NO_CHAT = new Set(["kosu", "shell", "task", "kimi", "glm"]);

const root = document.getElementById("pocket")!;
let tab: Tab = "home";
let state: State | null = null;
let reports: Report[] = [];
let reportsAt = 0;
let inSession = false;
let leaveSession: (() => void) | null = null;
let problem = "";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: { class?: string; text?: string; onclick?: () => void } = {},
  ...children: (Node | string | null | false | undefined)[]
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

function oneLine(text: string, max: number): string {
  const line = text
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/^\s*(?:#{1,6}|[-*•]|\d+\.)\s+/gm, "")
    .replace(/\*\*|`/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return line.length > max ? `${line.slice(0, max - 1)}…` : line;
}

function sessionState(session: Session): { label: string; tone: string } {
  if (session.asking || session.status === "waiting") return { label: "Needs you", tone: "warn" };
  if (session.status === "thinking" || session.status === "working" || session.quietMs < 4000) return { label: "Working", tone: "ok" };
  if (session.status === "done") {
    const when = ago(session.quietMs);
    return { label: when === "now" ? "Done just now" : `Done ${when} ago`, tone: "dim" };
  }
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
  if (Date.now() - reportsAt > 30000) {
    reportsAt = Date.now();
    reports = await api<Report[]>("inbox").catch(() => reports);
  }
  if (!inSession) render();
}

function render(): void {
  if (inSession) return;
  const scrolled = root.querySelector<HTMLElement>(".scroll")?.scrollTop ?? 0;
  root.replaceChildren(header(), body(), tabs());
  const main = root.querySelector<HTMLElement>(".scroll");
  if (main) main.scrollTop = scrolled;
}

function header(): HTMLElement {
  const titles: Record<Tab, string> = { home: "Panel", inbox: "Results", pc: "PC" };
  return el(
    "header",
    { class: "bar" },
    el("h1", { text: titles[tab] }),
    tab === "home" ? el("button", { class: "primary small", text: "Hand off", onclick: () => handOff() }) : null,
  );
}

function tabs(): HTMLElement {
  const waiting = (state?.asks.length ?? 0) + (state?.sessions.filter((s) => s.status === "waiting" && !s.asking).length ?? 0);
  const button = (name: Tab, label: string, badge = 0) =>
    el(
      "button",
      { class: tab === name ? "on" : "", onclick: () => switchTab(name) },
      el("span", { text: label }),
      badge ? el("b", { text: String(badge) }) : null,
    );
  return el("nav", { class: "tabs" }, button("home", "Home", waiting), button("inbox", "Results"), button("pc", "PC"));
}

function switchTab(next: Tab): void {
  tab = next;
  render();
  root.querySelector<HTMLElement>(".scroll")?.scrollTo(0, 0);
}

function body(): HTMLElement {
  const main = el("main", { class: "scroll" });
  if (problem) main.append(el("p", { class: "problem", text: problem }));
  if (!state) {
    main.append(el("p", { class: "empty", text: "Reaching the PC…" }));
    return main;
  }
  if (tab === "home") fillHome(main, state);
  if (tab === "inbox") fillResults(main, reports);
  if (tab === "pc") fillPc(main, state);
  return main;
}

function section(title: string, ...children: (Node | null)[]): HTMLElement {
  return el("section", { class: "group" }, el("h3", { text: title }), ...children);
}

function fillHome(main: HTMLElement, current: State): void {
  const waiting = current.sessions.filter((session) => session.status === "waiting" && !session.asking);
  if (current.asks.length || waiting.length) {
    main.append(
      section(
        "Needs you",
        ...current.asks.map((ask) => askCard(ask, current)),
        ...waiting.map((session) => sessionCard(session)),
      ),
    );
  }
  const rest = current.sessions
    .filter((session) => !waiting.includes(session))
    .sort((a, b) => rank(a) - rank(b) || a.quietMs - b.quietMs);
  if (rest.length) main.append(section("Sessions", ...rest.map((session) => sessionCard(session))));
  if (!current.sessions.length) {
    main.append(
      el(
        "div",
        { class: "blank" },
        el("p", { text: "Nothing is running on the PC." }),
        el("button", { class: "primary", text: "Hand off a task", onclick: () => handOff() }),
      ),
    );
  }
  if (reports.length) {
    main.append(
      section(
        "Latest results",
        ...reports.slice(0, 3).map((report) => reportCard(report, true)),
        el("button", { class: "quiet more", text: "All results", onclick: () => switchTab("inbox") }),
      ),
    );
  }
}

function rank(session: Session): number {
  const { tone } = sessionState(session);
  return tone === "warn" ? 0 : tone === "ok" ? 1 : 2;
}

function sessionCard(session: Session): HTMLElement {
  const { label, tone } = sessionState(session);
  const live = session.status === "working" || session.status === "thinking" || session.status === "waiting";
  const reply = live && session.detail ? session.detail : session.lastText;
  return el(
    "button",
    { class: `row ${tone === "warn" ? "urgent" : ""}`, onclick: () => openSession(session) },
    el(
      "div",
      { class: "row-top" },
      el("span", { class: "chip", text: engine(session.kind) }),
      el("span", { class: "place", text: session.project }),
      el("span", { class: `state ${tone}`, text: label }),
    ),
    el("div", { class: "row-title", text: session.title || session.project }),
    reply ? el("div", { class: "said-agent", text: oneLine(reply, 180) }) : null,
    session.lastPrompt ? el("div", { class: "said-you", text: `You: ${oneLine(session.lastPrompt, 100)}` }) : null,
    !reply && !session.lastPrompt ? el("div", { class: "said-you", text: "Nothing said yet" }) : null,
  );
}

function askCard(ask: Ask, current: State): HTMLElement {
  const spec = ask.spec;
  const text = String(spec.ask ?? spec.prompt ?? spec.action ?? "An agent asks you something");
  const session = current.sessions.find((candidate) => candidate.instance === ask.session);
  const card = el(
    "div",
    { class: "ask" },
    el("div", { class: "ask-from", text: `${session?.project ?? ask.project}${session ? ` · ${session.title}` : ""}` }),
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
      actions.append(
        el("button", { class: option.id === spec.rec ? "primary" : "", text: option.title, onclick: () => send({ id: option.id }) }),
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

function reportCard(report: Report, compact: boolean): HTMLElement {
  const card = el(
    "article",
    { class: "card report" },
    el(
      "div",
      { class: "row-top" },
      el("span", { class: "place strong", text: report.project ?? "" }),
      report.outcome ? el("span", { class: `state ${outcomeTone(report.outcome)}`, text: outcomeLabel(report.outcome) }) : null,
      el("span", { class: "when", text: ago(Date.now() - report.at) }),
    ),
    el("h2", { text: report.title ?? "Report" }),
    report.text ? el("p", { class: compact ? "clamp" : "", text: report.text }) : null,
  );
  const count = compact ? Math.min(report.images, 1) : report.images;
  for (let index = 0; index < count; index++) {
    const image = el("img", { class: compact ? "thumb" : "" });
    image.loading = "lazy";
    image.src = `/api/media/${encodeURIComponent(report.id)}/${index}`;
    image.alt = report.captions?.[index] ?? "";
    image.addEventListener("error", () => image.remove());
    image.addEventListener("click", (event) => {
      event.stopPropagation();
      window.open(image.src, "_blank");
    });
    card.append(image);
  }
  if (compact && report.images > 1) card.append(el("div", { class: "said-you", text: `${report.images} pictures` }));
  if (compact) card.addEventListener("click", () => switchTab("inbox"));
  return card;
}

function outcomeLabel(outcome: string): string {
  return { done: "Done", blocked: "Blocked", needs_decision: "Needs a decision", progress: "In progress" }[outcome] ?? outcome;
}

function outcomeTone(outcome: string): string {
  if (outcome === "done") return "ok";
  if (outcome === "blocked" || outcome === "needs_decision") return "warn";
  return "dim";
}

function fillResults(main: HTMLElement, list: Report[]): void {
  if (!list.length) {
    main.append(el("p", { class: "empty", text: "No results in the last month." }));
    return;
  }
  for (const report of list) main.append(reportCard(report, false));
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
      el(
        "section",
        { class: "card" },
        line("Board fleet", pc.fleet ? "on" : "off", pc.fleet ? "ok" : ""),
        el("p", { class: "hint left", text: "The fleet works through board issues on its own, one tab each." }),
        toggle,
      ),
    );
  }
}

async function handOff(): Promise<void> {
  let catalog: { projects: { id: string; name: string }[]; kinds: string[]; main: string };
  try {
    catalog = await api("projects");
  } catch (error) {
    toast((error as Error).message);
    return;
  }
  let kind = localStorage.getItem("pocket-engine") ?? "claude";
  const task = el("textarea", { class: "field" });
  task.rows = 4;
  task.placeholder = "What should happen? For example: fix the dice sound playing twice in Tavla";
  const project = el("select", { class: "field" });
  project.append(new Option("Main folder", catalog.main));
  for (const entry of [...catalog.projects].sort((a, b) => a.name.localeCompare(b.name))) {
    project.append(new Option(entry.name, entry.id));
  }
  project.value = localStorage.getItem("pocket-project") ?? catalog.main;
  const kinds = el("div", { class: "chips" });
  const paintKinds = () => {
    kinds.replaceChildren(
      ...catalog.kinds
        .filter((name) => name !== "shell")
        .map((name) =>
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
  const sheet = el("div", { class: "sheet" });
  const close = () => sheet.remove();
  sheet.addEventListener("click", (event) => {
    if (event.target === sheet) close();
  });
  const start = el("button", {
    class: "primary",
    text: "Start",
    onclick: async () => {
      const prompt = task.value.trim();
      if (!prompt) {
        toast("Say what should happen first");
        return;
      }
      start.disabled = true;
      try {
        await api("open", { project: project.value, kind, prompt, title: oneLine(prompt, 40) });
        localStorage.setItem("pocket-engine", kind);
        localStorage.setItem("pocket-project", project.value);
        close();
        toast(`${engine(kind)} is on it`);
        setTimeout(refresh, 1500);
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
      el("header", { class: "bar" }, el("h1", { text: "Hand off a task" }), el("button", { class: "quiet small", text: "Cancel", onclick: close })),
      task,
      el("label", { text: "Where" }),
      project,
      el("label", { text: "Who" }),
      kinds,
      start,
    ),
  );
  document.body.append(sheet);
  task.focus();
}

function inline(text: string): Node[] {
  return text.split(/(`[^`]+`|\*\*[^*]+\*\*)/).filter(Boolean).map((part) => {
    if (part.startsWith("`") && part.endsWith("`")) return el("code", { text: part.slice(1, -1) });
    if (part.startsWith("**") && part.endsWith("**")) return el("strong", { text: part.slice(2, -2) });
    return document.createTextNode(part);
  });
}

function markdown(text: string): HTMLElement {
  const box = el("div", { class: "md" });
  let list: HTMLElement | null = null;
  let code: string[] | null = null;
  for (const raw of text.split("\n")) {
    if (raw.trim().startsWith("```")) {
      if (code) {
        box.append(el("pre", { text: code.join("\n") }));
        code = null;
      } else {
        code = [];
        list = null;
      }
      continue;
    }
    if (code) {
      code.push(raw);
      continue;
    }
    const bullet = raw.match(/^\s*(?:[-*•]|\d+\.)\s+(.*)$/);
    if (bullet) {
      if (!list) {
        list = el("ul");
        box.append(list);
      }
      list.append(el("li", {}, ...inline(bullet[1])));
      continue;
    }
    list = null;
    const heading = raw.match(/^#{1,6}\s+(.*)$/);
    if (heading) box.append(el("p", { class: "h" }, ...inline(heading[1])));
    else if (raw.trim()) box.append(el("p", {}, ...inline(raw)));
  }
  if (code) box.append(el("pre", { text: code.join("\n") }));
  return box;
}

function permissionKeys(kind: string): [string, string, string][] {
  if (kind === "claude") {
    return [
      ["Allow", "1", "primary"],
      ["Always allow", "2", ""],
      ["Deny", "\x1b", "danger"],
    ];
  }
  return [
    ["Yes", "\r", "primary"],
    ["No", "\x1b", "danger"],
  ];
}

async function screenLines(session: Session, count: number): Promise<string> {
  const tail = await api<Tail>(`screen/${encodeURIComponent(session.id)}/0`);
  const term = new Terminal({ cols: tail.cols, rows: tail.rows, scrollback: 400, allowProposedApi: true });
  const host = el("div", { class: "xterm-host" });
  document.body.append(host);
  term.open(host);
  await new Promise<void>((done) => term.write(tail.data, done));
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let index = 0; index < buffer.length; index++) lines.push(buffer.getLine(index)?.translateToString(true) ?? "");
  term.dispose();
  host.remove();
  return lines
    .filter((line) => line.trim() && !/^\s*[─━═-]{16,}\s*$/.test(line))
    .slice(-count)
    .join("\n");
}

function openSession(session: Session): void {
  if (NO_CHAT.has(session.kind)) {
    follow(session, () => closeSession());
    return;
  }
  inSession = true;
  let current = session;
  let shown = "";
  let sending: string | null = null;
  let timer = 0;
  let stuck = true;
  const status = el("div", { class: "status" });
  const list = el("div", { class: "chat" });
  const needs = el("div", { class: "needs" });
  const scroller = el("main", { class: "scroll chat-scroll" }, list, needs);
  scroller.addEventListener("scroll", () => {
    stuck = scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 60;
  });
  const box = el("textarea", { class: "field compose" });
  box.rows = 1;
  box.placeholder = `Message ${engine(session.kind)}`;
  box.addEventListener("input", () => {
    box.rows = Math.min(6, Math.max(1, Math.ceil(box.scrollHeight / 22) - 1, box.value.split("\n").length));
  });
  const type = async (data: string) => {
    try {
      await api("input", { id: session.id, text: data });
    } catch (error) {
      toast((error as Error).message);
    }
  };
  const submit = async () => {
    const value = box.value.trim();
    if (!value) return;
    box.value = "";
    box.rows = 1;
    sending = value;
    paintMessages(lastMessages);
    await type(value.includes("\n") ? `\x1b[200~${value}\x1b[201~` : value);
    setTimeout(() => void type("\r"), 150);
  };
  const paintStatus = () => {
    const { label, tone } = sessionState(current);
    const live = current.status === "working" || current.status === "thinking";
    status.replaceChildren(el("span", { class: `dot ${tone}` }), el("span", { text: label }));
    if (live && current.detail) status.append(el("span", { class: "status-detail", text: oneLine(current.detail, 80) }));
  };
  let lastMessages: Message[] = [];
  const paintMessages = (messages: Message[]) => {
    lastMessages = messages;
    if (sending && messages.some((message) => message.mine && message.text.trim() === sending)) sending = null;
    const key = `${messages.length}:${messages.at(-1)?.text.length ?? 0}:${sending ?? ""}`;
    if (key === shown) return;
    shown = key;
    list.replaceChildren();
    if (!messages.length && !sending) list.append(el("p", { class: "empty", text: "No messages yet. Say what you need below." }));
    for (const message of messages) {
      list.append(
        el(
          "div",
          { class: `bubble ${message.mine ? "mine" : "theirs"}` },
          message.mine ? el("p", { text: message.text }) : markdown(message.text),
        ),
      );
    }
    if (sending) list.append(el("div", { class: "bubble mine pending" }, el("p", { text: sending })));
    if (stuck) scroller.scrollTop = scroller.scrollHeight;
  };
  let needsShown = false;
  const paintNeeds = async () => {
    const waiting = current.status === "waiting";
    if (!waiting) {
      needs.replaceChildren();
      needsShown = false;
      return;
    }
    if (needsShown) return;
    needsShown = true;
    const excerpt = await screenLines(current, 14).catch(() => "");
    needs.replaceChildren(
      el(
        "div",
        { class: "ask" },
        el("div", { class: "ask-from", text: "Waiting for you" }),
        el("div", { class: "ask-text", text: current.detail ?? "The agent asks something on its screen" }),
        excerpt ? el("pre", { class: "excerpt", text: excerpt }) : null,
        el(
          "div",
          { class: "ask-actions" },
          ...permissionKeys(current.kind).map(([label, data, tone]) =>
            el("button", {
              class: tone,
              text: label,
              onclick: () => {
                void type(data);
                needs.replaceChildren(el("p", { class: "empty", text: "Sent" }));
              },
            }),
          ),
        ),
      ),
    );
    if (stuck) scroller.scrollTop = scroller.scrollHeight;
  };
  const poll = async () => {
    if (!inSession) return;
    const [chat, fresh] = await Promise.all([
      api<{ messages: Message[] }>(`chat/${encodeURIComponent(session.id)}`).catch(() => null),
      api<State>("state").catch(() => null),
    ]);
    if (fresh) {
      state = fresh;
      const found = fresh.sessions.find((candidate) => candidate.id === session.id);
      if (!found) {
        toast("That session has ended");
        closeSession();
        return;
      }
      current = found;
      paintStatus();
      void paintNeeds();
    }
    if (chat) paintMessages(chat.messages);
  };
  root.replaceChildren(
    el(
      "header",
      { class: "bar" },
      el("button", { class: "quiet small", text: "‹ Back", onclick: () => closeSession() }),
      el(
        "div",
        { class: "bar-title" },
        el("strong", { text: session.title || session.project }),
        el("span", { text: `${engine(session.kind)} · ${session.project}` }),
      ),
      el("button", {
        class: "quiet small",
        text: "Terminal",
        onclick: () => {
          window.clearInterval(timer);
          follow(current, () => openSession(current));
        },
      }),
    ),
    status,
    scroller,
    el(
      "footer",
      { class: "compose-bar" },
      el(
        "div",
        { class: "compose-row" },
        box,
        el("button", { class: "primary", text: "Send", onclick: () => void submit() }),
      ),
      el(
        "div",
        { class: "keys small-keys" },
        el("button", { text: "Stop", onclick: () => void type("\x1b") }),
        el("button", { text: "Enter", onclick: () => void type("\r") }),
      ),
    ),
  );
  paintStatus();
  void poll();
  timer = window.setInterval(() => {
    if (!document.hidden) void poll();
  }, 2500);
  leaveSession = () => window.clearInterval(timer);
}

function closeSession(): void {
  leaveSession?.();
  leaveSession = null;
  inSession = false;
  render();
  void refresh();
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

function follow(session: Session, back: () => void): void {
  inSession = true;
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
  let timer = 0;
  const onResize = () => {
    fitted = "";
    void fitToPhone();
  };
  const close = () => {
    window.clearInterval(timer);
    window.removeEventListener("resize", onResize);
    document.removeEventListener("visibilitychange", onHidden);
    void release();
    term.dispose();
    leaveSession = null;
    back();
  };
  leaveSession = () => {
    window.clearInterval(timer);
    window.removeEventListener("resize", onResize);
    document.removeEventListener("visibilitychange", onHidden);
    void release();
    term.dispose();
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
  box.placeholder = "Type into the terminal";
  const submit = async () => {
    const value = box.value;
    if (!value.trim()) return send("\r");
    box.value = "";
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
        el("span", { text: `Terminal · ${engine(session.kind)}` }),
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
  let painted = 0;
  let stuckToBottom = true;
  view.addEventListener("scroll", () => {
    stuckToBottom = view.scrollTop + view.clientHeight >= view.scrollHeight - 40;
  });
  const paint = () => {
    text.textContent = rows(term);
    if (stuckToBottom) view.scrollTop = view.scrollHeight;
  };
  const poll = async () => {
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
  window.addEventListener("resize", onResize);
  void fitToPhone().then(() => setTimeout(poll, 300));
  timer = window.setInterval(() => {
    if (!document.hidden) void poll();
  }, 800);
}

function rows(term: Terminal): string {
  const buffer = term.buffer.active;
  const lines: string[] = [];
  for (let index = 0; index < buffer.length; index++) {
    const line = buffer.getLine(index);
    if (!line) continue;
    const raw = line.translateToString(true);
    lines.push(/^\s*[─━═-]{16,}\s*$/.test(raw) ? "─".repeat(Math.min(raw.trim().length, term.cols)) : raw);
  }
  while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
  return lines.slice(-600).join("\n");
}

render();
void refresh();
window.setInterval(() => {
  if (!document.hidden && !inSession) void refresh();
}, 3000);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden && !inSession) void refresh();
});
