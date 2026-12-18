/**
 * The `@mention` text the composer's file references use.
 *
 * A mention is the path below the project root, prefixed with `@`, and a folder
 * ends in `/` so the model can tell a directory from a file of the same name. A
 * path containing a space is quoted, because the mention has to survive being
 * read back out of the message as one token.
 *
 * The shape matches pi-web's `buildAtMentionText`, so a message written here
 * reads the same as one written in pi.
 */

/** The `@mention` for one file or folder of the project. */
export function atMention(path: string, isDir: boolean): string {
  const trimmed = path.replace(/\/+$/, "");
  const named = isDir ? `${trimmed}/` : trimmed;
  return named.includes(" ") ? `@"${named}" ` : `@${named} `;
}

/**
 * Append a mention to a draft.
 *
 * Text already in the box is kept: mentioning a file while asking a question is
 * the common case, and replacing what was typed would lose it. The separator is
 * one space, and a mention's own trailing space is kept, so two mentions in a
 * row read as two tokens.
 */
export function appendMention(draft: string, mention: string): string {
  const existing = draft.replace(/\s+$/, "");
  return existing ? `${existing} ${mention}` : mention;
}
