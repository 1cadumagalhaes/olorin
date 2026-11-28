# Olorin site design

Durable visual and UX decisions for the Olorin website. Read this file before changing a page or a component, and amend it here before deviating in code.

## Visual direction

- The site is an archival technical instrument. Its material is a SQLite ledger, a stage DAG, one JSON document per command and an integer exit code, so each page shows those objects at their real detail instead of describing them.
- Tone follows `docs/assets/brand/BRAND.md`: quiet, archival, cool, exact.
- Rejected: a dense terminal column as the hero. It repeats the CLI output the documentation already pastes and hides the ledger structure the reader came to see.
- Rejected: an isometric layer stack. The projection imposes a shape the state model does not have, and it turns every figure into ornament.
- Flat surfaces, one accent, one rule color. Depth comes from spacing and from the DAG perspective; nothing carries a shadow at rest.

## Color

- Set `color-scheme: light dark` on the root and override token values inside `@media (prefers-color-scheme: dark)`. Components read tokens only and never hold a literal hex value.
- Light tokens:

| token | value | role |
|---|---|---|
| `--bg` | `#FFFFFF` | page ground |
| `--surface` | `#F4F7FA` | panels, code blocks |
| `--surface-2` | `#E6EFF7` | selected row, inset panel |
| `--ink` | `#0F172A` | body text, headings |
| `--ink-muted` | `#475569` | captions, secondary lines |
| `--accent` | `#1E5B88` | primary button, links, active node |
| `--accent-ink` | `#FFFFFF` | text on `--accent` |
| `--secondary` | `#4F759B` | DAG edges, dividers, small marks |
| `--rule` | `#DCE3EC` | table rule, section divider |
| `--ok` | `#0F766E` | success state, exit 0 |
| `--warn` | `#B45309` | deferred state, warning |
| `--err` | `#B91C1C` | refused transition, exit 4 |

- Dark tokens:

| token | value | role |
|---|---|---|
| `--bg` | `#0B0F15` | page ground |
| `--surface` | `#111822` | panels, code blocks |
| `--surface-2` | `#16202E` | selected row, inset panel |
| `--ink` | `#F1F5F9` | body text, headings |
| `--ink-muted` | `#94A3B8` | captions, secondary lines |
| `--accent` | `#6BB3E0` | primary button, links, active node |
| `--accent-ink` | `#08111A` | text on `--accent` |
| `--secondary` | `#4F759B` | DAG edges, dividers, small marks |
| `--rule` | `#1E2A3B` | table rule, section divider |
| `--ok` | `#5EEAD4` | success state, exit 0 |
| `--warn` | `#FBBF24` | deferred state, warning |
| `--err` | `#F87171` | refused transition, exit 4 |

- Measured contrast against `--bg`: light ink 17.85:1, muted ink 7.58:1, accent 7.22:1, `--ok` 5.47:1, `--warn` 5.02:1, `--err` 6.47:1. Dark ink 17.53:1, muted ink 7.49:1, accent 8.37:1, `--ok` 12.98:1, `--warn` 11.51:1, `--err` 6.94:1. Every pair clears WCAG AA for body text.
- `--secondary` reaches 4.83:1 on white and 3.69:1 on dark `--surface`. Use it for edges, rules and marks, never for text in the dark theme.

## Typography

- Body and headings use the system sans stack, starting with `system-ui`. No webfont is downloaded; the page renders in the reader's own UI face.
- Monospace is `"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, monospace`, used only for CLI commands, code, entity ids and the exit and version columns.
- Numbers in tables and in counters carry `font-variant-numeric: tabular-nums`, so digits do not shift between rows.
- Body text sits at 16 px minimum with a 1.5 to 1.6 line height; the measure caps near 68 characters.
- `<h1>` occupies at most two lines at 375 px and at 1280 px. A longer title is cut in copy, not shrunk in type.

## Layout and navigation

- Two languages, structurally parallel: English at `/`, `/docs/`, `/changelog/`; Brazilian Portuguese at `/pt-br/`, `/pt-br/docs/`, `/pt-br/changelog/`.
- A language switch points at the same page in the other tree. Each page carries `<link rel="alternate" hreflang>` for both trees plus `x-default`.
- Every internal link is relative, so the site works from a file path and from a subdirectory.
- Brand art loads through `<picture>`: the light asset from `docs/assets/brand/*.svg` and the `-inverse.svg` variant under the dark media query.
- The top bar holds the lockup, four navigation links (`Docs`, `Changelog`, `llms.txt`, `GitHub`) and the language switch. It has no border rule and no background of its own.
- The footer sits on the active theme `--bg` (`#FFFFFF` light, `#0B0F15` dark) and reads `Olorin 0.2.0, AGPL-3.0-or-later.` The site footer never names the storage schema version and never mentions Tengwar; the Tengwar attribution lives in `docs/assets/brand/BRAND.md`.

## Components

### Hero

- One display title, at most two lines, in sentence case.
- One plain paragraph under the title. No subtitle stack.
- One primary button pointing at the documentation.
- Behind the text, a borderless interactive spatial DAG: canvas 2D with a perspective projection, node hit areas exposed as HTML buttons so the graph is reachable by keyboard and screen reader.
- An `IntersectionObserver` pauses the animation when the canvas leaves the viewport.
- `prefers-reduced-motion: reduce` renders one static frame and stops the loop.
- Without JavaScript, an inline SVG draws the same graph as a still image and the hero text stays complete.

### What Olorin does

- An interactive ledger inspector, not a feature grid. One `olor stage submit` write is shown through three views: `Records facts`, `Validates transitions`, `Reports JSON`.
- A two-state toggle replays the same write against healthy state (`Valid write, exit 0`) and against a superseded claim (`Fenced claim, exit 4`), so the error path is shown, not described.
- Without JavaScript the three views render stacked as static prose, all visible, in the same order.
- Each view names real fields: `attempt.id`, `lifecycle`, `review.state`, `task.status`, `error.details.reason`.

## Voice

- Copy follows the unslop rules 3 to 33 in English and in Brazilian Portuguese: no em dashes, no en dashes, no middle-dot metadata bars, straight quotes, sentence case headings, active voice.
- Sentence case everywhere except proper nouns. Headings state the thing, not a slogan.
- Numbers are concrete: `50 subcommands`, `exit 4`, `v5`, `200 rows`. A claim without a number gets cut.
- Brazilian Portuguese uses `você`, Brazilian spelling and Brazilian verb forms.
- Errors in copy name the code the reader will see (`claim_fenced`, exit 4) and the next command to run.
- No exclamation marks, no emojis, no "not just X but Y".

## Non-goals

- No gradients.
- No drop shadows at rest.
- No backdrop blur.
- No generic three-card grids.
- No isometric cube stacks.
- No pill badges and no eyebrow labels above headings.
- No client framework hydration bundle; JavaScript stays small, hand-written and optional.
- No analytics in v1.
