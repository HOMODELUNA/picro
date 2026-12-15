# pi 1.10.0 interop fixtures

These files pin picro's compatibility with **pi 1.10.0**. Tests consume them
through the real loaders in `src/`; nothing here is generated at test time and
no test touches the network.

## Provenance

| Path | Origin |
|---|---|
| `sessions/*.jsonl` | Synthetic v3 sessions hand-written from pi 1.10.0 `docs/session-format.md` and `docs/message-types.md`. They contain no user data. |
| `sessions/expected/*.json` | Expected provider-message projections for the sessions, maintained by hand next to the sessions. |
| `settings/` | Synthetic user and project settings shaped after pi 1.10.0 `schemas/settings.schema.json` and `docs/settings.md`. Includes nested `compaction`, `retry`, user-only `defaultProjectTrust`, an ignored key, and an unknown key. |
| `models/` | Synthetic `models.json` shaped after pi 1.10.0 `schemas/models.schema.json` and `docs/models-configuration.md`. Contains an OpenAI-compatible provider, a custom OpenAI-compatible provider, `modelOverrides`, thinking fields, and an `anthropic-messages` provider that picro skips with a warning. |
| `auth/` | Synthetic `auth.json` shaped after pi 1.10.0 `docs/configuration.md` and `dist/core/auth-storage.js`. Every key is clearly fake (`sk-picro-fixture-*`, `fake-*`). |
| `skills/` | Synthetic Agent Skills files matching pi 1.10.0 `docs/skills.md`. Covers a normal skill, `disable-model-invocation`, XML escaping in the description, nested discovery, and canonical-path deduplication. |
| `prompts/` | Synthetic prompt templates matching pi 1.10.0 `docs/prompt-templates.md`. Covers `description`, `argument-hint`, argument defaults, a missing-description fallback, and a nested file that default discovery ignores. |

No file was copied verbatim from a user configuration. No real credentials,
API keys, session IDs, home directories, or provider responses are included.

## Verify

The fixtures are asserted by `tests/interop.rs` (and the sessions by
`tests/session_context.rs`). Run:

```bash
cargo test --test interop
cargo test --test session_context
cargo test --test json
```

Every JSON and JSONL fixture must parse, every frontmatter block must be valid
YAML, and each session must project to its `sessions/expected/*.json` file.

## Regenerate

There is intentionally no generator. To extend a fixture:

1. Read the pi 1.10.0 schema or doc named in the provenance table.
2. Edit the JSON/YAML/JSONL by hand and keep the values synthetic.
3. Update the matching `sessions/expected/*.json` projection.
4. Run the commands above.

Real pi is never invoked by default. `PI_INTEROP=1 cargo test --test interop`
runs an opt-in, network-free `pi --version` smoke test when a 1.10.x binary is
on `PATH`; otherwise the test prints a skip notice and returns.
