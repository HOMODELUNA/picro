/**
 * What the composer's text means.
 *
 * The chat box is also picro's command line: `/compact` compacts the context,
 * `/skill:<name>` runs a skill, a loaded template expands, and `!command` runs a
 * shell command in the project folder. The TUI classifies its input the same
 * way; this is the browser's copy of that rule, kept pure so the behaviour is
 * testable without a page.
 *
 * The rule is pi's: a leading `/` or `!` is a command only when the text is a
 * single line, so a message that merely starts with a slash — a path, a quoted
 * snippet — still reaches the model.
 */

/** A built-in slash command the page can run. */
export type BuiltinCommand = {
  name: string;
  description: string;
};

/**
 * The built-in commands this page implements.
 *
 * pi-web offers `/copy`, `/clone` and `/side` too; picro has no such API, so
 * they are not offered rather than offered and refused.
 */
export const BUILTIN_COMMANDS: readonly BuiltinCommand[] = [
  { name: "compact", description: "Summarize older context; optional focus" },
  { name: "name", description: "Name this session" },
  { name: "session", description: "Show the session's id and folder" },
];

/** A slash command or a skill the server discovered, in pi's `get_commands` shape. */
export type ServerCommand = {
  name: string;
  description?: string;
  source: "prompt" | "skill";
};

/** What one submission means. */
export type ComposerInput =
  | { kind: "prompt"; text: string }
  | { kind: "shell"; command: string; intoContext: boolean }
  | { kind: "compact"; instructions: string | null }
  | { kind: "name"; name: string }
  | { kind: "session" }
  | { kind: "skill"; name: string; args: string }
  | { kind: "unsupported"; name: string }
  | { kind: "unknown"; name: string };

/** Slash commands picro recognizes but cannot run, mirroring the TUI's list. */
export const UNSUPPORTED_COMMANDS: readonly string[] = [
  "tree",
  "fork",
  "clone",
  "share",
  "export",
  "copy",
  "debug",
  "help",
  "model",
  "thinking",
  "new",
  "resume",
  "reload",
  "trust",
  "quit",
  "exit",
];

/**
 * Classify one submission.
 *
 * `templates` is the set of prompt template names the server loaded: a leading
 * `/name` that is a template is a prompt, which is how pi treats a name that is
 * not a built-in command.
 */
export function classifyInput(text: string, templates: readonly string[] = []): ComposerInput {
  const trimmed = text.trim();
  if (!trimmed) {
    return { kind: "prompt", text: "" };
  }
  // A command is one line: a multi-line message is prose, even if its first
  // character is a slash or a bang.
  if (!trimmed.includes("\n")) {
    if (trimmed.startsWith("!!")) {
      return { kind: "shell", command: trimmed.slice(2).trim(), intoContext: false };
    }
    if (trimmed.startsWith("!")) {
      return { kind: "shell", command: trimmed.slice(1).trim(), intoContext: true };
    }
    if (trimmed.startsWith("/")) {
      return classifySlash(trimmed.slice(1), templates);
    }
  }
  return { kind: "prompt", text: trimmed };
}

function classifySlash(rest: string, templates: readonly string[]): ComposerInput {
  const match = /^(\S+)(?:\s+([\s\S]*))?$/.exec(rest);
  const name = match?.[1] ?? "";
  const args = (match?.[2] ?? "").trim();

  if (name.startsWith("skill:")) {
    return { kind: "skill", name: name.slice("skill:".length), args };
  }
  switch (name) {
    case "compact":
      // The rest of the line is the focus, as `/compact <focus>` in the TUI.
      return { kind: "compact", instructions: args ? args : null };
    case "name":
      return { kind: "name", name: args };
    case "session":
      return { kind: "session" };
    default:
      break;
  }
  if (UNSUPPORTED_COMMANDS.includes(name)) {
    return { kind: "unsupported", name };
  }
  if (templates.includes(name)) {
    // A template expands on the server: the message is sent as typed.
    return { kind: "prompt", text: `/${name}${args ? ` ${args}` : ""}` };
  }
  return { kind: "unknown", name };
}

/** One candidate in the slash menu. */
export type CompletionCandidate = {
  /** What a click inserts, e.g. `/compact` or `/skill:pdf-tools`. */
  insert: string;
  name: string;
  description: string;
  source: "builtin" | "prompt" | "skill";
};

/**
 * The slash-command menu for a draft.
 *
 * Returns `null` when the draft does not name a command: the menu shows only
 * while the first token is a command being typed. A space ends it, because what
 * follows is the command's argument, not its name.
 */
export function slashMenu(
  draft: string,
  serverCommands: readonly ServerCommand[],
): CompletionCandidate[] | null {
  const match = /^\/([^\s]*)$/.exec(draft);
  if (!match) {
    return null;
  }
  const query = match[1].toLowerCase();
  const candidates: CompletionCandidate[] = [];
  for (const command of BUILTIN_COMMANDS) {
    candidates.push({
      insert: `/${command.name}`,
      name: `/${command.name}`,
      description: command.description,
      source: "builtin",
    });
  }
  for (const command of serverCommands) {
    candidates.push({
      insert: `/${command.name}`,
      name: `/${command.name}`,
      description: command.description ?? "",
      source: command.source,
    });
  }
  if (!query) {
    return candidates;
  }
  // Prefix matches first, then the rest; each half keeps its declared order.
  const prefix: CompletionCandidate[] = [];
  const rest: CompletionCandidate[] = [];
  for (const candidate of candidates) {
    const name = candidate.name.toLowerCase();
    if (name.includes(query)) {
      (name.startsWith(`/${query}`) ? prefix : rest).push(candidate);
    }
  }
  return [...prefix, ...rest];
}
