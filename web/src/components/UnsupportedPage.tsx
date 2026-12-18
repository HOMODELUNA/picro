/**
 * The page shown when a URL asks for a feature this build does not have.
 *
 * A blank page or a crash would leave the user unsure whether picro is broken. The
 * point of this screen is to say three things: the feature is not here, that is
 * intentional for now, and here is the way back to what does work.
 */

import type { MissingCapability } from "@/lib/capabilities";

export function UnsupportedPage({
  capability,
  product,
  onBack,
}: {
  capability: MissingCapability;
  product: string;
  onBack: () => void;
}) {
  return (
    <main className="gate unsupported-page">
      <p className="eyebrow">{product}</p>
      <h1>{capability.name} is not available yet</h1>
      <p>
        This build of picro does not implement {capability.name.toLowerCase()}. The
        page is not broken — the feature has not been built, and nothing was
        attempted on your behalf.
      </p>
      <p className="unsupported-hint">
        Chat, sessions, models, tools, and project trust all work.
      </p>
      <button type="button" className="unsupported-back" onClick={onBack}>
        Back to the chat
      </button>
    </main>
  );
}

/**
 * The page shown when a non-chat URL belongs to nothing.
 *
 * Distinct from the missing-feature page: this one means the address was mistyped,
 * and saying "not implemented" would send the user looking for a feature that was
 * never planned under that name.
 */
export function UnknownPage({ path, onBack }: { path: string; onBack: () => void }) {
  return (
    <main className="gate unsupported-page">
      <h1>Page not found</h1>
      <p>
        Nothing in picro answers <code>{path}</code>.
      </p>
      <button type="button" className="unsupported-back" onClick={onBack}>
        Back to the chat
      </button>
    </main>
  );
}
