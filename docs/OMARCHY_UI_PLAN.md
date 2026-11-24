# DVRDesk Native — Omarchy UI overhaul

Scope: `native/` only (Rust + egui 0.29 + libmpv). Not a Qt rewrite: the
Omarchy app conventions (live theme, window-matched corners, keyboard-first,
`?` overlay, sentence-case copy, say-what's-wrong) are adopted inside the
existing egui app. Windows/non-Omarchy Linux must keep working with a
built-in fallback palette.

## Design direction

DVRDesk should look like it was shipped with Omarchy: it sits next to
foot, Walker and Waybar and wears the same clothes. That means:

- **The theme's own palette, live.** Every color comes from
  `~/.local/state/omarchy/current/theme/colors.toml` (all of it, not just the
  accent), re-read when the theme switches. No hardcoded blues, grays,
  `Color32::YELLOW`, `LIGHT_GRAY` etc. anywhere in `src/ui`.
- **One typeface: the system monospace (JetBrainsMono Nerd Font).** Omarchy
  is monospace everywhere. Hierarchy comes from size and weight, not from a
  second family. Nerd Font glyphs replace the emoji PNG nav icons and the
  ⬆/⬇/✖/▶ workarounds.
- **Corners follow Hyprland.** `decoration:rounding` (0 on this machine), so
  sharp by default. Small elements cap at `min(4, radius)`.
- **The Hyprland border as the selection language.** Active/selected things
  get the selection fill plus a 2px accent bar on their leading edge — the
  same move as Hyprland's active-window border. This is the one recurring
  motif; nothing else is decorative.
- **Spend boldness on the player.** The video is always full-bleed; controls
  are a HUD floating over it on scrims. Everything else stays quiet, flat and
  dense like a terminal app.

## Tokens

### Palette roles (`theme::Palette`)

| Role            | colors.toml key       | Use |
|-----------------|-----------------------|-----|
| `bg`            | `background`          | Central panel, page body |
| `surface`       | `dark_background`     | Sidebar, page headers, list panes |
| `sunken`        | `darker_background`   | Text inputs, scrubber track base, code |
| `raised`        | `lighter_background`  | Popups, menus, hover fill, dialogs |
| `selection`     | `selection`           | Selected row/item fill |
| `fg`            | `foreground`          | Body text |
| `fg_dim`        | `light_foreground`    | Secondary text (metadata, counts) |
| `fg_muted`      | `muted`               | Tertiary text, disabled, placeholders |
| `accent`        | `accent`              | Active bar, progress, focus, primary button |
| `on_accent`     | `background`          | Text/glyphs on an accent fill |
| `border`        | lerp(bg, fg, 0.14)    | 1px separators and outlines |
| `danger`        | `red`                 | Errors, delete, *Live* / recording pill |
| `warn`          | `yellow`              | Commercial segments, warnings |
| `ok`            | `green`               | Success, watched |
| `info`          | `cyan`                | Neutral pills (HD, CC, rating) |
| `special`       | `magenta`             | Favorites |
| `mode`          | `mode`                | `dark` / `light` |
| `radius`        | hyprctl rounding      | Panels, buttons, popups |

Fallback when Omarchy isn't present: a dark palette (bg `#1e1e1e`, surface
`#181818`, sunken `#121212`, raised `#2a2a2a`, selection `#333333`, fg
`#e6e6e6`, fg_dim `#b4b4b4`, fg_muted `#7a7a7a`, accent `#FFD60A`, danger
`#ef5f6b`, warn `#f2c14e`, ok `#8fce76`, info `#7fc8d8`, special `#b39ddb`)
and a light counterpart, chosen by the existing `settings.theme`
preference. On Omarchy the theme preference is ignored (mode comes from
colors.toml) and Settings says so.

### Type (points; one family)

| Style                 | Size | Weight |
|-----------------------|------|--------|
| `Small` (meta, pills) | 11   | regular |
| `Body`, `Button`      | 13   | regular |
| `Monospace`           | 13   | regular |
| section heading (`kit::section`) | 14 | bold |
| `Heading` (page title)| 20   | bold |
| player title          | 22   | bold |

Bold is a named family `"bold"` (JetBrainsMono NF Bold). Sentence case
everywhere; no all-caps labels; no `→` on buttons; no `A · B · C` joins
(use separate muted spans with spacing).

### Spacing

`item_spacing 8×6`, `button_padding 10×5`, `interact_size.y 28`, page
margin 20 horizontal / 16 vertical, list row height 36 (40 with a
thumbnail line), sidebar row 36.

## Layout

```
┌─ surface ──────┬─ bg ─────────────────────────────────────────────────┐
│ DVRDesk     󰍜 │ Videos                         [Title ▾] [󰒽]        │ ← page_header
│ [Home ▾]       │──────────────────────────────────────────────────────│ ← 1px border
│▌󰔟 Recent       │ list pane (surface)  │ detail / items (bg)           │
│ 󰐻 Live         │▌Adam Savage’s Tested │ ▢▢ title                    ▶ │
│ 󰔂 TV shows     │ Diggnation        1  │ ▢▢ title                      │
│ 󰿎 Movies       │                      │                               │
│ 󰕧 Videos       │                      │                               │
│ 󰉋 Collections  │                      │                               │
│ 󰇚 Downloads    │                      │                               │
│ 󰍉 Search       │                      │                               │
│                │                      │                               │
│ 󰒓 Settings     │                      │                               │
└────────────────┴──────────────────────┴───────────────────────────────┘
```
Left-aligned throughout. Counts are right-aligned, `fg_dim`, not in
parentheses. Settings is pinned to the bottom of the sidebar.

### Player (the called-out bug)

Today the docked player lays the controls out *above* the video and gives
the video what's left, so showing controls shrinks the picture
(`player_overlay.rs`, docked branch). New rule: **the video rect is always
the full viewport rect**, docked and PIP alike; controls only ever paint
over it.

```
┌──────────────────────────────────────────────────────────────────────┐
│░ Show title (22 bold)                                   [Live]   󰅖 ░│ top scrim (black 0→70% alpha), ~96px
│░ Episode / channel line (fg_dim)                                    ░│
│                                                                      │
│                         full-bleed video                             │
│                                                                      │
│░ 12:04 ━━━━━━━━━━━━━━━━●━━━━━──▬▬──────────────────────── 44:10    ░│ scrubber: 4px track, accent fill,
│░        󰴪 10   [ 󰏤 ]   30 󰵱             󰅹 CC  1x  󰒭 Ads   󰹙  󰊓   ░│ warn ad segments, 12px handle on hover
└──────────────────────────────────────────────────────────────────────┘ bottom scrim, ~120px
```
- Controls fade (≈150ms, `ctx.animate_bool_with_time`) and stay visible
  while paused, while the pointer is over a control, or while a menu is
  open. When hidden, the cursor is hidden too.
- Single click on the video toggles pause (docked); double-click toggles
  fullscreen; PIP keeps drag-to-move and its resize handles.
- Diagnostics (Stats / Copy report / Save frame) move into a `󰇙` overflow
  menu, only when diagnostics are enabled.
- "Pop Out" becomes picture-in-picture (`󰹙`), "Dock" in PIP.
- The layout is a pure function (`fn hud_layout(viewport: Rect) ->
  HudLayout { video, top, bottom }`) with a unit test asserting
  `video == viewport` regardless of visibility.

## Shared API (built in phase 1, used by everyone)

`src/theme.rs`
- `pub struct Palette { … roles above …, pub radius: f32, pub dark: bool, pub omarchy: bool }`
- `pub fn palette() -> std::sync::Arc<Palette>` — current palette, global.
- `pub fn install(ctx: &egui::Context, settings_theme: egui::ThemePreference)` —
  fonts + style, called from `App::new`.
- `pub fn tick(ctx: &egui::Context, settings_theme: egui::ThemePreference)` —
  called each frame from `App::update`; cheap; applies a reload when the
  background watcher thread flagged a theme change, or when the fallback
  preference changed.
- `pub fn small_radius() -> f32` (= min(4, radius)).

`src/ui/kit.rs`
- `pub mod icon { pub const PLAY: &str = "\u{…}"; … }` — every glyph verified
  present in JetBrainsMono Nerd Font.
- `icon_button(ui, icon, tooltip) -> Response` — frameless, 28×28, hover fill `raised`.
- `button(ui, icon: Option<&str>, label) -> Response` — framed secondary.
- `primary_button(ui, icon, label) -> Response` — accent fill, `on_accent` text.
- `page_header(ui, title, |ui| right_side_controls)` — title left, controls
  right-aligned on the same row, 1px `border` rule beneath.
- `section(ui, text)` — 14pt bold section heading.
- `pill(ui, text, color) -> Response` — Small text, color at ~20% alpha fill,
  color text, `small_radius`.
- `select_row(ui, selected, text, trailing: Option<&str>) -> Response` —
  full-width truncating row with the accent-bar selection treatment; trailing
  text right-aligned in `fg_dim`.
- `accent_bar(painter, rect)` — the 2px leading-edge bar.
- `empty_state(ui, icon, title, hint)` — centered, muted.
- `error_state(ui, message, retry: bool) -> bool` — says what went wrong and
  what to do; returns retry clicked.

## Work split (phase 2, parallel; each agent owns only its files)

| Agent | Files it may edit |
|-------|-------------------|
| Player   | `src/ui/player_overlay.rs` |
| Shell    | `src/app.rs`, `src/main.rs`, `src/ui/mod.rs`, `src/ui/mpv_needed.rs`, `assets/icons/` |
| Browse   | `src/ui/media_card.rs`, `recording_detail.rs`, `recent.rs`, `tv_shows.rs`, `movies.rs`, `library.rs`, `collections.rs`, `thumb.rs` |
| Live     | `src/ui/live.rs`, `src/ui/guide_dialog.rs` |
| Settings | `src/ui/settings.rs`, `file_details.rs`, `search.rs`, `downloads_screen.rs` |

Rules for every agent: use `theme::palette()` and `ui::kit` instead of
literal colors/sizes; don't change behavior, data flow, or public function
signatures used by `app.rs` (unless you own `app.rs`); keep existing tests
passing (`cargo test`), no new clippy warnings; don't commit. If you need
a kit helper that doesn't exist, write a local private helper and note it
in your report rather than editing `kit.rs`.

---

# Phase 3: adaptive layout and keyboard navigation

Omarchy tiles windows, so DVRDesk gets whatever Hyprland hands it: full
screen, half, a third, a stacked quarter. At 2× scaling on a 1080p-logical
display that is anywhere from ~1900 down to ~400 points wide and ~500 tall.
The tiler ignores `min_inner_size`, so the app must adapt instead of
assuming 900×600. One design, three width classes, decided from the
window's width each frame (no stored state, no jumps on resize):

| Class     | Window width | Sidebar | Two-pane screens |
|-----------|--------------|---------|------------------|
| `Wide`    | ≥ 1100 pt    | expanded (unless user collapsed it) | list + detail side by side |
| `Medium`  | 700–1100     | icon rail (52 pt) | list + detail side by side, list ≈ 40% |
| `Compact` | < 700        | icon rail | one pane at a time: list, then detail with a back button |

`min_inner_size` drops to 360×320 for floating windows.

```
Compact, list                     Compact, detail
┌──┬────────────────────────┐     ┌──┬────────────────────────┐
│󰋚 │ Videos        [Title▾]󰒼│     │󰋚 │ 󰁍 Adam Savage’s Tested  │
│󰐻 │────────────────────────│     │󰐻 │────────────────────────│
│󰔂 │ 3Blue1Brown         25 │     │󰔂 │ ▢▢ One Day Builds…     │
│󰿎 │▌Adam Savage’s Tested 30│ ⏎→  │󰿎 │▌▢▢ Worst Workshop…   ▶ │
│▌󰕧│ Diggnation           1 │ ←⎋  │▌󰕧│ ▢▢ Golden Rule…        │
│  │ …                      │     │  │ …                      │
│󰒓 │                        │     │󰒓 │                        │
└──┴────────────────────────┘     └──┴────────────────────────┘
```
- `page_header` puts its right-side controls on a second row when they and
  the title don't fit on one.
- Grids (Movies, episode cards) compute their column count from the width;
  never a horizontal scrollbar.
- Live guide in Compact: channel column shrinks to logo + number (no
  name), and the visible time span shrinks so cells stay readable.
- The player already adapts (bands capped, buttons drop from the overflow
  side); in Compact the title band uses 16pt.

## Keyboard model

Everything reachable without a mouse. Keys are read only when no text
field has focus (`ctx.wants_keyboard_input()` is false), no popup/menu is
open, and the player isn't covering the window (it has its own keys).

Global
| Key | Action |
|-----|--------|
| `1`–`8` | Recent, Live, TV shows, Movies, Videos, Collections, Downloads, Search |
| `,` | Settings |
| `/` | Search: jumps to the screen's own search field (Live's guide search, the Search screen's field) |
| `[` | Collapse / expand the sidebar (Wide only) |
| `?` | Keyboard shortcuts |

Lists and panes (every list/detail screen)
| Key | Action |
|-----|--------|
| `j` / `↓`, `k` / `↑` | Move the cursor |
| `g` / `Home`, `G` / `End` | First / last |
| `PgDn` / `PgUp` | Move a page |
| `Enter` / `l` / `→` | Open: move focus into the detail pane (Compact: show it) |
| `Esc` / `h` / `←` / `Backspace` | Back: focus returns to the list (Compact: show it) |
| `p` | Play the item under the cursor |
| `w` | Toggle watched (where the screen supports it) |
| `d` / `x` / `Delete` | Delete (opens the existing confirmation) |

- One pane is *active*. Its cursor row gets the accent bar; the other
  pane's selected row keeps the selection fill with a `fg_muted` bar.
- Moving the cursor by keyboard scrolls the row into view
  (`scroll_to_me(None)`), and changing the list cursor updates the detail
  pane exactly as a click does.
- Dialogs: `Esc` closes, `Enter` triggers the primary button.

Live guide
| Key | Action |
|-----|--------|
| `j`/`k`/`↑`/`↓` | Previous / next channel |
| `h`/`l`/`←`/`→` | Previous / next program on the channel (scrolls time) |
| `t` | Jump to now |
| `[` `]` with `Shift` | Previous / next day |
| `Enter` | Program details (existing dialog); `p` watch the channel live |

## Shared infrastructure (phase 3A)

`src/ui/layout.rs`
- `pub enum WidthClass { Compact, Medium, Wide }` and
  `pub fn width_class(ctx: &egui::Context) -> WidthClass` (from the root
  viewport's `screen_rect().width()`).
- `pub struct PaneState { pub detail_active: bool }` (Default: list active).
- `pub fn two_pane(ui, id, state: &mut PaneState, has_detail: bool,
  list: impl FnOnce(&mut Ui, bool /*active*/), detail: impl FnOnce(&mut Ui, bool))`
  — Medium/Wide: resizable left `SidePanel::show_inside` (default 40%,
  clamped) + remaining area; Compact: only the active pane, detail gets a
  back row (`CHEVRON_LEFT` icon button). Back/Open keys flip
  `detail_active`. Keeps the documented SidePanel width-feedback
  safeguards (auto_shrink, truncation).

`src/ui/nav.rs`
- `pub enum ListKey { Up, Down, Top, Bottom, PageUp, PageDown, Open, Back, Play, ToggleWatched, Delete }`
- `pub fn list_keys(ctx) -> Option<ListKey>` — consumes the key, applies the
  gating rules above.
- `pub fn move_cursor(cur: Option<usize>, len: usize, key: ListKey, page: usize) -> Option<usize>`
  — pure, unit-tested.
- `pub fn global_keys(ctx) -> Option<GlobalKey>` for the shell.
- `pub fn keys_enabled(ctx) -> bool` (the gating rule, exposed).
