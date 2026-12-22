# Web UI upstream notes

The `web/` project is the picro Web UI frontend.

- Upstream reference: pi-web `0.22.2` (see `wang/plan-webui.md`).
- pi baseline: `1.10.0`.
- Current state: tickets 01–14. Chat, sessions, models/tools, projects and
  trust, settings, capabilities, the file explorer, the terminal dock, and the
  read-only Git panel (status, diffs, worktrees) are implemented. Ticket 11
  (release and end-to-end verification) remains.

## Why the components are not copied verbatim

The plan (W4) expected pi-web's chat rendering to be copied with minor changes.
It cannot be, and the reason is measurable: `components/MessageView.tsx` imports
91 files transitively, and that closure includes `fs`, `node:path`, `node:os`,
`child_process`, `fs/promises`, `crypto`, `js-yaml`, `typebox` and
`@earendil-works/pi-ai`. Those are server-side or SDK modules; pulling them into
a Vite bundle breaks the build or ships a megabyte of unusable code. Ticket 04
therefore states two hard requirements that copying violates directly:

- "不把 Next.js 或 pi SDK 打进浏览器 bundle"
- "替换 Next.js 专属依赖"

So this ticket builds the rendering layer against picro's own API shapes instead,
following pi-web's layout and vocabulary. The bundle check below is part of the
ticket's verification: no Node built-in, no `next/`, no pi SDK.

## What was written here, and what it corresponds to upstream

| picro file | pi-web counterpart | Change |
|---|---|---|
| `src/components/MessageView.tsx` | `components/MessageView.tsx` (2414 lines) | Rewritten: keeps the user/assistant/thinking layout and the aborted/error/empty notices; drops subagents, codemode, MCP and web cards, which picro does not have |
| `src/components/MarkdownBody.tsx` | `components/MarkdownBody.tsx` | Rewritten: GFM plus Prism code blocks; no KaTeX or Mermaid yet. Links open in a new tab by default, and a preview claims project-relative ones (`src/lib/links.ts`) to open in the right panel |
| `src/components/ToolCallCard.tsx` | part of `MessageView.tsx` | Rewritten: name, argument summary, collapsible output, duration, failure state |
| `src/lib/transcript.ts` | `hooks/useAgentSession.ts` (2706 lines) | New: a pure reducer for streamed deltas, which upstream does inline in the hook |
| `src/lib/highlight.ts` | `hooks/usePrismLanguages.ts`, `lib/prism-languages.ts` | Rewritten: a fixed language set instead of a runtime-loaded one |
| `src/lib/router.ts` | `next/navigation` | New: History API for one route |
| `src/api/client.ts`, `src/api/types.ts` | `lib/api-types.ts`, `lib/agent-events.ts` | Rewritten against `docs/spec/01-cli.md` section 4.8 |
| `src/components/FilePanel.tsx`, `src/hooks/useFileTree.ts` | file explorer components | Rewritten against picro's file API; lazy directory tree and search in the left column, preview in the right panel |
| `src/components/FileStatusBar.tsx`, `src/components/FileDocument.tsx`, `src/lib/size.ts` | `components/FileViewer.tsx`'s toolbar (`file-viewer-toolbar`: path, language / lines / size, `@` mention, download) | New: the same bar above every previewed file, built from picro's `FileContents` instead of pi-web's watch and edit state. `FileDocument` draws a file (bar over the document) once, for both the tree's preview and a document opened from a link; `formatSize` and the line count live in `src/lib/size.ts` so they can be tested on their own |
| `src/components/RightPanel.tsx` | `right-panel-container` plus pi-web's file panel | New: the right half of the layout, a tab strip over the file preview and the terminal |
| `src/components/Splitter.tsx`, `src/hooks/useLayout.ts` | `right-panel-resize-handle`, `panel-resize-handle` | New: draggable dividers with keyboard access; sizes kept in `localStorage` |
| `src/components/SessionSidebar.tsx` (delete control) | row delete + confirmation in `components/SessionTree.tsx` | New: a hover-revealed `×` that turns the row into its own question (Cancel focused) before `DELETE /api/sessions/:id`; no bulk delete and no project-wide delete |
| `src/components/GitPanel.tsx`, `src/hooks/useGit.ts` | Git panel and worktree list | Rewritten as read-only views over picro's `git`, `git/diff`, and `worktrees` routes; the diff opens as a right-panel tab instead of an inline viewer |
| `src/components/ContextGauge.tsx` | session-stats button in `components/AppShell.tsx` | New: a footer bar plus `% / window` label fed by the server's `contextUsage`; the thresholds (70% / 90%) and the compact count formatting follow pi-web |
| `src/lib/mention.ts`, `src/hooks/useDraft.ts` | `lib/file-fuzzy.ts` (`buildAtMentionText`), composer state in `ChatWindow.tsx` | New: the `@mention` text shape and the draft shared by the composer and the file panel, so a hover action can insert a path |
| `src/lib/composer.ts` | slash-command menu and `!` handling in `ChatInput.tsx` | New: the composer's input classification (`/command`, `/skill:`, `!command`) and the command menu's candidates |
| `src/components/TerminalPanel.tsx` | `components/TerminalPanel.tsx` | Rewritten against picro's terminal API with `@xterm/xterm` and `@xterm/addon-fit`; no pi SDK or Node built-ins |
| `src/styles.css` | `app/globals.css` (3417 lines) | Rewritten for the features implemented here, with pi-web's colour and spacing language |

Nothing from pi-web is copied yet, so its MIT notice is not reproduced here. Once
a file is copied verbatim, record it above with its original path and add the
upstream MIT notice alongside it.

## Known differences from pi-web

- No KaTeX or Mermaid rendering; maths and diagrams show as their source.
- The Git panel is read-only: staging, committing, and creating or removing
  worktrees are left to the terminal. The file explorer and terminal dock are
  written in pi-web's layout and vocabulary rather than copied.
- No message editing, fork, or `/tree`; picro has no such API.
- Tool cards show text output; image results are not rendered yet.
- The composer queues a follow-up while a turn runs instead of steering, because
  picro's control layer refuses in-turn steering.

## Bundle guard

`pnpm build` must not pull in a Node built-in, `next/`, or the pi SDK. Verify:

```bash
cd web
pnpm build
grep -c 'node:fs\|child_process\|earendil\|next/' dist/assets/*.js   # each 0
```

## Build and test

```bash
pnpm --dir web install
pnpm --dir web typecheck
pnpm --dir web test        # vitest: reducer and page behaviour in jsdom
pnpm --dir web build
```

The server serves `web/dist` with:

```bash
picro --mode http --webui-assets web/dist
```
