/**
 * Markdown rendering for transcript text.
 *
 * pi-web renders through `react-markdown` with GFM, KaTeX and Mermaid. picro's
 * first slice keeps the parts a coding transcript needs — GFM tables, task
 * lists, and fenced code with syntax highlighting — and leaves maths and
 * diagrams to a later ticket, because KaTeX and Mermaid are large additions that
 * no picro reply has needed yet (see `web/UPSTREAM.md`).
 *
 * The same plugins and element mapping are used everywhere, so a code block
 * looks the same in a reply and in a tool result.
 *
 * Links are the one place where context matters. A reply's links leave picro —
 * they are the web pages the model is talking about — while a link inside a
 * previewed file names a document in the project, and opening that in a second
 * browser tab would lose the page the user is working in. So the preview passes
 * a handler, and the link becomes a way to read the next file in the panel.
 */

import { memo } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";

import { highlight, isHighlighted } from "@/lib/highlight";

type Props = {
  text: string;
  /** Rendered inside a tool card, which already has its own frame. */
  compact?: boolean;
  /**
   * Follow a link inside a previewed document instead of leaving the page.
   * Returns true when it took the link; false leaves the anchor to the browser,
   * which opens it in a new tab as any other link in the transcript does.
   */
  onFollowLink?: (href: string) => boolean;
};

function CodeBlock({ language, code }: { language: string; code: string }) {
  const highlighted = isHighlighted(language) ? highlight(code, language) : null;
  return (
    <div className="code-block">
      {language ? <span className="code-language">{language}</span> : null}
      <pre>
        {highlighted ? (
          // The highlighter escapes the source before adding markup, so this
          // HTML only ever contains what the highlighter itself emitted.
          <code dangerouslySetInnerHTML={{ __html: highlighted }} />
        ) : (
          <code>{code}</code>
        )}
      </pre>
    </div>
  );
}

export const MarkdownBody = memo(function MarkdownBody({ text, compact, onFollowLink }: Props) {
  return (
    <div className={compact ? "markdown markdown-compact" : "markdown"}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          a({ href, children }) {
            // Every link opens in a new tab by default: keeping the page in
            // place means a misclick never loses the conversation. In a
            // previewed document the caller may claim the link first, because a
            // relative link there is a file of this project rather than a page
            // on the web.
            return (
              <a
                href={href}
                target="_blank"
                rel="noreferrer noopener"
                onClick={(event) => {
                  if (onFollowLink && href && onFollowLink(href)) {
                    event.preventDefault();
                  }
                }}
              >
                {children}
              </a>
            );
          },
          code({ className, children, ...rest }) {
            const text = String(children).replace(/\n$/, "");
            const match = /language-([\w+-]+)/.exec(className ?? "");
            // A fenced block names its language; an inline snippet does not and
            // is rendered as text by the `pre` handler below.
            if (match) {
              return <CodeBlock language={match[1]} code={text} />;
            }
            return (
              <code className="inline-code" {...rest}>
                {children}
              </code>
            );
          },
          pre({ children }) {
            return <>{children}</>;
          },
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
});
