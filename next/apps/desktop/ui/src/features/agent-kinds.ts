
import type { IconName } from "../icons";

export type SessionKind =
  | "claude"
  | "codex"
  | "grok"
  | "dshline"
  | "kimi"
  | "glm"
  | "opencode"
  | "opencode-kimi-k3"
  | "opencode-deepseek-v4-flash"
  | "kosu"
  | "shell"
  | "fleet";

export type EngineDef = { kind: SessionKind; glyph: IconName; name: string; sub?: string };

export const ENGINES: EngineDef[] = [
  { kind: "shell", glyph: "terminal", name: "Shell" },
  { kind: "claude", glyph: "agent", name: "Claude" },
  { kind: "codex", glyph: "code", name: "Codex" },
  { kind: "grok", glyph: "agent", name: "Grok" },
  { kind: "kimi", glyph: "agent", name: "Kimi" },
  { kind: "glm", glyph: "agent", name: "GLM" },
  { kind: "opencode", glyph: "code", name: "opencode" },
  { kind: "opencode-kimi-k3", glyph: "code", name: "Kimi K3", sub: "opencode" },
  { kind: "opencode-deepseek-v4-flash", glyph: "code", name: "DeepSeek v4 Flash", sub: "opencode" },
  { kind: "dshline", glyph: "code", name: "DeepSeek", sub: "Harness" },
  { kind: "kosu", glyph: "code", name: "kosu", sub: "DeepSeek Flash" },
];

const AGENT_KINDS = new Set(ENGINES.filter((e) => e.kind !== "shell").map((e) => e.kind));

export const isAgentKind = (kind: string): boolean => AGENT_KINDS.has(kind as SessionKind);
