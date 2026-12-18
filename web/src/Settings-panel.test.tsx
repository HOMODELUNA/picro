/**
 * The settings panel and the appearance store.
 *
 * Two rules drive these tests. Appearance is the browser's and must survive a
 * reload without touching the server. Server defaults are written to picro's own
 * settings file, and a refused write must leave the panel showing the old value
 * rather than the one the user asked for.
 */

import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import App from "@/App";
import {
  DEFAULT_APPEARANCE,
  applyAppearance,
  readAppearance,
  useAppearance,
} from "@/hooks/useAppearance";

type Control = {
  /** The server's effective settings. */
  effective: Record<string, unknown>;
  /** Every change set written through the API. */
  writes: Array<Record<string, unknown>>;
  /** Refuse the next write with this message. */
  refuse: string | null;
  reads: number;
};

const CONTROL: Control = {
  effective: {
    defaultProvider: null,
    defaultModel: null,
    defaultThinkingLevel: null,
    defaultTools: null,
    hideThinkingBlock: false,
  },
  writes: [],
  refuse: null,
  reads: 0,
};

function response(body: unknown, status = 200) {
  const text = JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText: "",
    text: async () => text,
    json: async () => JSON.parse(text),
  } as unknown as Response;
}

const WRITABLE = [
  "defaultProvider",
  "defaultModel",
  "defaultThinkingLevel",
  "defaultTools",
  "hideThinkingBlock",
];

function install() {
  CONTROL.writes = [];
  CONTROL.refuse = null;
  CONTROL.reads = 0;
  CONTROL.effective = {
    defaultProvider: null,
    defaultModel: null,
    defaultThinkingLevel: null,
    defaultTools: null,
    hideThinkingBlock: false,
  };

  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url === "/healthz") {
        return response({ status: "ok", version: "0.1.1", webui: true, cwd: "/work" });
      }
      if (url.startsWith("/api/settings")) {
        if (init?.method === "PUT") {
          const changes = JSON.parse(String(init.body)) as Record<string, unknown>;
          if (CONTROL.refuse) {
            const message = CONTROL.refuse;
            CONTROL.refuse = null;
            return response({ error: message }, 400);
          }
          CONTROL.writes.push(changes);
          for (const [key, value] of Object.entries(changes)) {
            CONTROL.effective[key] = value;
          }
          return response({ effective: CONTROL.effective, raw: {}, writable: WRITABLE });
        }
        CONTROL.reads += 1;
        return response({ effective: CONTROL.effective, raw: {}, writable: WRITABLE });
      }
      if (url === "/api/models") {
        return response({
          models: { "faux:faux-1": "Faux One" },
          modelList: [
            {
              provider: "faux",
              providerName: "faux",
              id: "faux-1",
              name: "Faux One",
              reasoning: true,
              input: ["text"],
              contextWindow: 128000,
              maxTokens: 16384,
            },
          ],
          defaultModel: { provider: "faux", modelId: "faux-1" },
          defaultThinkingLevel: "medium",
          thinkingLevels: { "faux:faux-1": ["off", "low", "medium", "high"] },
          isScoped: false,
        });
      }
      if (url === "/api/tools/settings") {
        return response({ tools: ["read", "bash"], available: ["read", "bash", "edit", "write"] });
      }
      if (url.startsWith("/api/project-trust")) {
        return response({ requiresTrust: false, trusted: true, decision: null, inherited: false });
      }
      if (url === "/api/sessions") {
        return response({ sessions: [], broken: [], runningSessionIds: [], sessionListVersion: "v" });
      }
      if (url === "/api/sessions/session-1") {
        return response({
          info: { id: "session-1" },
          context: { messages: [], entryIds: [], oldestEntryId: null, hasMore: false },
          leafId: null,
        });
      }
      if (url.endsWith("/lease")) {
        return response({ success: true, running: false });
      }
      if (url.startsWith("/api/agent/session-1") && init?.method === "POST") {
        return response({ success: true, data: null });
      }
      if (url.startsWith("/api/agent/session-1")) {
        return response({ running: false, state: {} });
      }
      if (url.startsWith("/api/git/status")) {
        return response({ isGitRepository: false, repositoryRoot: null, files: [], additions: 0, deletions: 0 });
      }
      if (url.startsWith("/api/git/diff")) {
        return response({ supported: false });
      }
      if (url.startsWith("/api/worktrees")) {
        return response({ projectRoot: null, projectKey: null, isGit: false, isTopLevel: false, currentWorktreePath: null, worktrees: [] });
      }
      return response({ error: "unexpected" }, 500);
    }),
  );

  vi.stubGlobal(
    "EventSource",
    class {
      onmessage: ((message: MessageEvent<string>) => void) | null = null;
      onerror: ((event: Event) => void) | null = null;
      constructor(public readonly url: string) {}
      close() {}
    },
  );
}

beforeEach(() => {
  install();
  window.localStorage.clear();
  window.history.replaceState(null, "", "/sessions/session-1");
  // `applyAppearance` reads the media query; jsdom answers `false`.
  vi.stubGlobal(
    "matchMedia",
    vi.fn(() => ({ matches: false, addEventListener: () => undefined, removeEventListener: () => undefined })),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("readAppearance", () => {
  it("returns the defaults when nothing is stored", () => {
    expect(readAppearance(window.localStorage)).toEqual(DEFAULT_APPEARANCE);
  });

  it("round-trips a stored appearance", () => {
    const stored = { theme: "light", fontSize: "large", chatWidth: "wide" };
    window.localStorage.setItem("picro.appearance.v1", JSON.stringify(stored));
    expect(readAppearance(window.localStorage)).toEqual(stored);
  });

  it("falls back field by field for a partial or corrupt entry", () => {
    window.localStorage.setItem(
      "picro.appearance.v1",
      JSON.stringify({ theme: "light", fontSize: "enormous" }),
    );
    expect(readAppearance(window.localStorage)).toEqual({
      theme: "light",
      fontSize: DEFAULT_APPEARANCE.fontSize,
      chatWidth: DEFAULT_APPEARANCE.chatWidth,
    });

    window.localStorage.setItem("picro.appearance.v1", "not json");
    expect(readAppearance(window.localStorage)).toEqual(DEFAULT_APPEARANCE);
  });

  it("survives a storage that throws", () => {
    const broken = {
      getItem: () => {
        throw new Error("denied");
      },
    };
    // A private-mode browser can refuse to read; the defaults still work.
    expect(() => readAppearance(broken as unknown as Storage)).not.toThrow();
  });
});

describe("applyAppearance", () => {
  it("sets the theme and the layout properties", () => {
    const root = document.createElement("div");
    applyAppearance({ theme: "light", fontSize: "large", chatWidth: "narrow" }, root, true);
    expect(root.dataset.theme).toBe("light");
    expect(root.style.getPropertyValue("--font-size-base")).toBe("18px");
    expect(root.style.getPropertyValue("--chat-max-width")).toBe("40rem");
  });

  it("resolves the system theme against the OS preference", () => {
    const root = document.createElement("div");
    applyAppearance({ ...DEFAULT_APPEARANCE, theme: "system" }, root, false);
    expect(root.dataset.theme).toBe("light");
    applyAppearance({ ...DEFAULT_APPEARANCE, theme: "system" }, root, true);
    expect(root.dataset.theme).toBe("dark");
  });
});

describe("useAppearance", () => {
  it("persists a change and re-applies it", async () => {
    function Probe() {
      const store = useAppearance();
      return (
        <button type="button" onClick={() => store.setAppearance({ theme: "light" })}>
          {store.appearance.theme}
        </button>
      );
    }
    const user = userEvent.setup();
    render(<Probe />);

    await user.click(screen.getByRole("button"));
    await waitFor(() => expect(screen.getByRole("button").textContent).toBe("light"));
    expect(document.documentElement.dataset.theme).toBe("light");

    const stored = JSON.parse(window.localStorage.getItem("picro.appearance.v1") ?? "{}");
    expect(stored.theme).toBe("light");
  });

  it("resets to the defaults", async () => {
    window.localStorage.setItem(
      "picro.appearance.v1",
      JSON.stringify({ theme: "dark", fontSize: "compact", chatWidth: "wide" }),
    );
    function Probe() {
      const store = useAppearance();
      return (
        <>
          <span>{store.appearance.fontSize}</span>
          <button type="button" onClick={store.reset}>
            reset
          </button>
        </>
      );
    }
    const user = userEvent.setup();
    render(<Probe />);
    expect(screen.getByText("compact")).toBeTruthy();

    await user.click(screen.getByRole("button", { name: "reset" }));
    await waitFor(() =>
      expect(screen.getByText(DEFAULT_APPEARANCE.fontSize)).toBeTruthy(),
    );
  });
});

describe("the settings panel", () => {
  it("opens and closes", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "Settings" }));
    expect(await screen.findByRole("dialog", { name: "Settings" })).toBeTruthy();

    await user.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("offers only the sections picro implements", async () => {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Settings" }));

    const dialog = await screen.findByRole("dialog");
    expect(screen.getByText("Appearance")).toBeTruthy();
    expect(screen.getByText("Session defaults")).toBeTruthy();
    // The unsupported panels have no entry at all, not an empty one. The
    // terminal toggle lives in the footer, not in this dialog.
    for (const absent of ["Terminal", "Git", "MCP", "Plugins", "Subagents"]) {
      expect(within(dialog).queryByText(absent)).toBeNull();
    }
  });

  it("changes the theme and keeps it after a reload", async () => {
    const user = userEvent.setup();
    const first = render(<App />);

    await user.click(await screen.findByRole("button", { name: "Settings" }));
    await user.selectOptions(await screen.findByLabelText("Theme"), "light");
    await waitFor(() => expect(document.documentElement.dataset.theme).toBe("light"));

    // A reload re-reads the stored appearance. The value lives in local storage,
    // so a fresh `readAppearance` — not the component's state — is what restores
    // it, which is exactly what a page load does.
    const stored = JSON.parse(window.localStorage.getItem("picro.appearance.v1") ?? "{}");
    expect(stored.theme).toBe("light");
    expect(readAppearance(window.localStorage).theme).toBe("light");
    void first;
  });

  it("saves a session default to the server", async () => {
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "Settings" }));
    const level = await screen.findByLabelText("Default thinking level");
    await waitFor(() => expect((level as HTMLSelectElement).disabled).toBe(false));
    await user.selectOptions(level, "high");

    await waitFor(() =>
      expect(CONTROL.writes).toContainEqual({ defaultThinkingLevel: "high" }),
    );
  });

  it("reports a refused save and keeps showing the old value", async () => {
    const user = userEvent.setup();
    CONTROL.effective.hideThinkingBlock = false;
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "Settings" }));
    const hide = (await screen.findByLabelText("Hide thinking blocks")) as HTMLInputElement;
    await waitFor(() => expect(hide.checked).toBe(false));

    CONTROL.refuse = "setting 'hideThinkingBlock' is not supported by picro";
    await user.click(hide);

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("not supported");
    // The checkbox still shows what the server holds, not what was asked for.
    expect(hide.checked).toBe(false);
  });

  it("shows the default tool preset as all tools when none is set", async () => {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Settings" }));

    const read = (await screen.findByRole("checkbox", { name: "read" })) as HTMLInputElement;
    // No `defaultTools` means every available tool is the preset.
    await waitFor(() => expect(read.checked).toBe(true));
  });

  it("saves a tool preset change", async () => {
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "Settings" }));

    const edit = (await screen.findByRole("checkbox", { name: "edit" })) as HTMLInputElement;
    await waitFor(() => expect(edit.checked).toBe(true));
    await user.click(edit);

    await waitFor(() => {
      const write = CONTROL.writes.find((entry) => "defaultTools" in entry);
      expect(write).toBeTruthy();
      expect((write?.defaultTools as string[]).includes("edit")).toBe(false);
    });
  });

  it("reads the effective values on open, not a local guess", async () => {
    CONTROL.effective.defaultModel = "faux-1";
    CONTROL.effective.hideThinkingBlock = true;
    const user = userEvent.setup();
    render(<App />);

    await user.click(await screen.findByRole("button", { name: "Settings" }));
    const model = (await screen.findByLabelText("Default model")) as HTMLInputElement;
    await waitFor(() => expect(model.value).toBe("faux-1"));
    const hide = (await screen.findByLabelText("Hide thinking blocks")) as HTMLInputElement;
    expect(hide.checked).toBe(true);
    expect(CONTROL.reads).toBeGreaterThan(0);
  });
});

describe("appearance reaches the document", () => {
  it("applies the stored font size and width on load", async () => {
    window.localStorage.setItem(
      "picro.appearance.v1",
      JSON.stringify({ theme: "dark", fontSize: "large", chatWidth: "narrow" }),
    );
    await act(async () => {
      render(<App />);
    });
    await waitFor(() =>
      expect(document.documentElement.style.getPropertyValue("--font-size-base")).toBe("18px"),
    );
    expect(document.documentElement.style.getPropertyValue("--chat-max-width")).toBe("40rem");
  });
});
