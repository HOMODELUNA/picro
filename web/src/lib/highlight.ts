/**
 * Syntax highlighting for fenced code blocks.
 *
 * Prism is imported per language rather than wholesale: the full bundle is about
 * a megabyte, and a coding agent's replies are almost always one of a handful of
 * languages. A language that is not registered falls back to plain text, which
 * still renders correctly.
 */

import Prism from "prismjs";
import "prismjs/components/prism-bash";
import "prismjs/components/prism-css";
import "prismjs/components/prism-diff";
import "prismjs/components/prism-go";
import "prismjs/components/prism-java";
import "prismjs/components/prism-javascript";
import "prismjs/components/prism-json";
import "prismjs/components/prism-markdown";
import "prismjs/components/prism-python";
import "prismjs/components/prism-rust";
import "prismjs/components/prism-toml";
import "prismjs/components/prism-typescript";
import "prismjs/components/prism-yaml";
// A dialect grammar extends its base, so both have to be loaded in order.
import "prismjs/components/prism-jsx";
import "prismjs/components/prism-tsx";

/** Prism names for the aliases a fence is likely to use. */
const ALIASES: Record<string, string> = {
  js: "javascript",
  jsx: "javascript",
  ts: "typescript",
  sh: "bash",
  shell: "bash",
  zsh: "bash",
  console: "bash",
  yml: "yaml",
  md: "markdown",
  py: "python",
  rs: "rust",
  golang: "go",
  html: "markup",
  xml: "markup",
  patch: "diff",
};

/** Whether a fence's language has a registered grammar. */
export function isHighlighted(language: string): boolean {
  return Boolean(grammarFor(language));
}

function grammarFor(language: string): Prism.Grammar | undefined {
  const name = language.toLowerCase();
  return Prism.languages[ALIASES[name] ?? name];
}

/**
 * Highlight `code` as `language`.
 *
 * Returns HTML with every source character escaped: a fence containing `<script>`
 * shows as text, which is why the caller may use `dangerouslySetInnerHTML`.
 */
export function highlight(code: string, language: string): string | null {
  const grammar = grammarFor(language);
  if (!grammar) {
    return null;
  }
  return Prism.highlight(code, grammar, language);
}
