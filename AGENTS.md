# AGENTS.md

## Preferences

- Write in ASCII: a typographic glyph becomes its ASCII equivalent, and a dash never serves as punctuation.

## Models

- Model first: a feature finds the model it belongs to, and logic with no model behind it is a design bug, not a shortcut.
- One concern per model, one copy of its rule: the model states its contract and enforces it at its border, so no caller re-checks.
- A feature reuses, extends or reshapes a model, never answers the same question with a parallel structure; reshaping is a refactor that lands in the model itself.
- The model follows the phenomenon, not its callers: when a feature will not fit, the model is wrong, so fix it everywhere at once.
- Rules derive design, and design feeds back into the rules: a derived case exposes a missing capability or concept, which reshapes the model and its rules instead of becoming a one-off exception.

## Version Control

- Never push or publish without an explicit instruction.
- The crate is beta: versions stay in `0.minor.patch`, minor for breaking changes, patch for compatible updates.
- README commands use interval syntax, e.g. `--version ">=0.1.2, <0.2.0"`.
- Do not add tests unless the user explicitly asks for them.
- Tests written to check a change are temporary: delete them before committing.

### Commit Messages

- Write only one short subject line, no more than 50 characters.
- Do not end the subject line with any punctuation.
- Use a clear imperative mood.
- Write commit messages in English.
- Use the format `<type>: <description>`, e.g. `fix: keep wrapped linear rows one fixed size`.
- Common `<type>` values: `feat`, `fix`, `docs`, `style`, `refactor`, `test`, `chore`, `revert`.

## Code Style

- `cargo fmt` is always authoritative. Run it after every change and never hand-format against it.
- Indentation within a function, counting the level the function itself introduces, must not exceed three levels; two levels is preferred.
- Keep single-line `if` as `if`; only use `match { true/false }` when it spans multiple lines.
- Do not split logic into many small helper methods; keep a routine cohesive.
- Stay lazy at all times: never collect unless a later read or reuse actually needs it.
- A doc comment opens with a single summary paragraph describing purpose and use, without implementation detail.
- Order declarations from abstract to concrete, so a reader meets an idea before the code that serves it; a section that only supports an earlier one comes after it.

### Import Statements

Goal: imports must survive `cargo fmt` unwrapped, in the fewest possible lines.

- Fold `use`s that share a prefix into one braced group (`use a::{b::B, c::C};`), nesting braces at most one level deep.
- Keep every `use` on a single line, splitting a group into separate `use`s whenever `cargo fmt` would otherwise wrap its braces onto new lines.
- Group declarations by visibility: never mix `pub` and non-`pub` items, though kinds such as `mod` and `use` may interleave within a group.
- Only this shape is hand-decided; ordering and sorting are left to `cargo fmt`.
