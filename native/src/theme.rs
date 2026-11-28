//! Palette, fonts and egui style for the whole app.
//!
//! On Omarchy the palette is read from
//! `~/.local/state/omarchy/current/theme/colors.toml` and kept live: a
//! background thread notices theme switches and `tick()` re-applies the
//! style. Anywhere else a built-in dark/light palette is used, picked by the
//! `ThemePreference` setting. One font family (the system monospace, with a
//! bundled JetBrainsMono Nerd Font behind it for icon glyphs).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime};

use egui::{
    epaint::Shadow, Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Margin,
    Rounding, Stroke, Style, TextStyle, Theme, ThemePreference, Vec2, Visuals,
};

/// Semantic colors plus shape, resolved from the active theme.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub sunken: Color32,
    pub raised: Color32,
    pub selection: Color32,
    pub fg: Color32,
    pub fg_dim: Color32,
    pub fg_muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub border: Color32,
    pub danger: Color32,
    pub warn: Color32,
    pub ok: Color32,
    pub info: Color32,
    pub special: Color32,
    /// Corner radius for panels, buttons and popups.
    pub radius: f32,
    pub dark: bool,
    /// True when read from an Omarchy `colors.toml` (theme preference ignored).
    pub omarchy: bool,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Per-channel sRGB blend, `t` = 0 gives `a`, 1 gives `b`.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let f = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

impl Palette {
    /// Backing for channel logos. Most are transparent PNGs with dark ink
    /// (CBS's is solid black), so the plate is always light: a light tint
    /// of the foreground in dark themes, the sunken role in light ones.
    pub fn logo_plate(&self) -> Color32 {
        if self.dark {
            mix(self.fg, self.bg, 0.15)
        } else {
            self.sunken
        }
    }

    /// Built-in palette used when no Omarchy theme is present.
    pub fn fallback(dark: bool) -> Palette {
        if dark {
            let (bg, fg) = (hex(0x1e1e1e), hex(0xe6e6e6));
            Palette {
                bg,
                surface: hex(0x181818),
                sunken: hex(0x121212),
                raised: hex(0x2a2a2a),
                selection: hex(0x333333),
                fg,
                fg_dim: hex(0xb4b4b4),
                fg_muted: hex(0x7a7a7a),
                accent: hex(0xFFD60A),
                on_accent: hex(0x121212),
                border: mix(bg, fg, 0.14),
                danger: hex(0xef5f6b),
                warn: hex(0xf2c14e),
                ok: hex(0x8fce76),
                info: hex(0x7fc8d8),
                special: hex(0xb39ddb),
                radius: 4.0,
                dark: true,
                omarchy: false,
            }
        } else {
            let (bg, fg) = (hex(0xf5f5f5), hex(0x1e1e1e));
            Palette {
                bg,
                surface: hex(0xebebeb),
                sunken: hex(0xffffff),
                raised: hex(0xffffff),
                selection: hex(0xdcdcdc),
                fg,
                fg_dim: hex(0x4a4a4a),
                fg_muted: hex(0x8a8a8a),
                accent: hex(0xe0b000),
                on_accent: hex(0x1a1a1a),
                border: mix(bg, fg, 0.14),
                danger: hex(0xc62f3d),
                warn: hex(0xa86a00),
                ok: hex(0x3d8b37),
                info: hex(0x1f7f93),
                special: hex(0x7e57c2),
                radius: 4.0,
                dark: false,
                omarchy: false,
            }
        }
    }

    /// Build a palette from the text of an Omarchy `colors.toml`. Missing
    /// keys are derived from `background`/`foreground` or taken from the
    /// fallback palette of the same mode.
    pub fn from_colors_toml(text: &str, radius: f32) -> Palette {
        let map = parse_colors(text);
        let get = |k: &str| map.get(k).copied();

        let mode_dark = match map_mode(text) {
            Some(d) => d,
            None => match get("background") {
                // Infer from luminance when `mode` is absent.
                Some(c) => (c.r() as u32 * 299 + c.g() as u32 * 587 + c.b() as u32 * 114) < 128_000,
                None => true,
            },
        };
        let base = Palette::fallback(mode_dark);

        let bg = get("background").unwrap_or(base.bg);
        let fg = get("foreground").unwrap_or(base.fg);
        let (dark_t, darker_t) = if mode_dark { (0.18, 0.35) } else { (0.04, 0.0) };
        let black = Color32::BLACK;
        let white = Color32::WHITE;
        let surface = get("dark_background").unwrap_or_else(|| mix(bg, black, dark_t));
        let sunken = get("darker_background").unwrap_or_else(|| {
            if mode_dark {
                mix(bg, black, darker_t)
            } else {
                white
            }
        });
        let raised = get("lighter_background").unwrap_or_else(|| mix(bg, fg, 0.08));
        let selection = get("selection").unwrap_or_else(|| mix(bg, fg, 0.15));
        let fg_dim = get("light_foreground").unwrap_or_else(|| mix(fg, bg, 0.25));
        let fg_muted = get("muted").unwrap_or_else(|| mix(fg, bg, 0.55));

        Palette {
            bg,
            surface,
            sunken,
            raised,
            selection,
            fg,
            fg_dim,
            fg_muted,
            accent: get("accent").unwrap_or(base.accent),
            on_accent: bg,
            border: mix(bg, fg, 0.14),
            danger: get("red").unwrap_or(base.danger),
            warn: get("yellow").unwrap_or(base.warn),
            ok: get("green").unwrap_or(base.ok),
            info: get("cyan").unwrap_or(base.info),
            special: get("magenta").unwrap_or(base.special),
            radius,
            dark: mode_dark,
            omarchy: true,
        }
    }
}

/// `small_radius` for a given palette radius.
fn small_of(radius: f32) -> f32 {
    radius.min(4.0)
}

/// Parse `#rrggbb` (optionally without `#` or with `0x`).
fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#').trim_start_matches("0x");
    if s.len() != 6 {
        return None;
    }
    u32::from_str_radix(s, 16).ok().map(hex)
}

/// Value of `key = "value"` / `key = value` with trailing comments removed.
fn parse_value(raw: &str) -> &str {
    let raw = raw.trim();
    if let Some(rest) = raw.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        raw.split(|c: char| c.is_whitespace() || c == '#')
            .next()
            .unwrap_or("")
    }
}

fn kv_lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            return None;
        }
        let (k, v) = line.split_once('=')?;
        Some((k.trim(), parse_value(v)))
    })
}

/// Every `key = "#rrggbb"` pair in the file.
fn parse_colors(text: &str) -> HashMap<&str, Color32> {
    kv_lines(text)
        .filter_map(|(k, v)| parse_hex(v).map(|c| (k, c)))
        .collect()
}

/// `mode = "dark" | "light"` as `Some(is_dark)`.
fn map_mode(text: &str) -> Option<bool> {
    kv_lines(text)
        .find(|(k, _)| *k == "mode")
        .and_then(|(_, v)| match v.to_ascii_lowercase().as_str() {
            "dark" => Some(true),
            "light" => Some(false),
            _ => None,
        })
}

/// `{"option": "decoration:rounding", "int": 0, ...}` to the rounding value.
fn parse_hypr_rounding(json: &str) -> Option<f32> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let n = v.get("int")?.as_i64()?;
    Some(n.max(0) as f32)
}

/// Hyprland's window rounding, or 0 if Hyprland/hyprctl isn't available.
fn hypr_rounding() -> f32 {
    if !cfg!(target_os = "linux") || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return 0.0;
    }
    std::process::Command::new("hyprctl")
        .args(["getoption", "decoration:rounding", "-j"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_hypr_rounding(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(0.0)
}

// ---------------------------------------------------------------------
// Omarchy files and global state

fn omarchy_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let state = directories::BaseDirs::new()?.state_dir()?.to_path_buf();
    Some(state.join("omarchy/current"))
}

fn load_omarchy() -> Option<Palette> {
    let text = std::fs::read_to_string(omarchy_dir()?.join("theme/colors.toml")).ok()?;
    Some(Palette::from_colors_toml(&text, hypr_rounding()))
}

/// What the watcher compares between polls.
fn omarchy_signature() -> (Option<String>, Option<SystemTime>) {
    let Some(dir) = omarchy_dir() else {
        return (None, None);
    };
    let generation = std::fs::read_to_string(dir.join("theme.generation")).ok();
    // `metadata` follows the symlink; stat fresh every time.
    let mtime = std::fs::metadata(dir.join("theme/colors.toml"))
        .and_then(|m| m.modified())
        .ok();
    (generation, mtime)
}

struct State {
    /// The palette `palette()` hands out.
    current: RwLock<Arc<Palette>>,
    /// Latest Omarchy palette, `None` when no theme file exists.
    omarchy: RwLock<Option<Arc<Palette>>>,
    dirty: AtomicBool,
    /// Preference and OS theme the fallback palette was last chosen for.
    applied: Mutex<Option<(ThemePreference, Option<Theme>)>>,
}

fn state() -> &'static State {
    static S: OnceLock<State> = OnceLock::new();
    S.get_or_init(|| State {
        current: RwLock::new(Arc::new(Palette::fallback(true))),
        omarchy: RwLock::new(None),
        dirty: AtomicBool::new(false),
        applied: Mutex::new(None),
    })
}

/// The current palette (cheap clone of an `Arc`).
pub fn palette() -> Arc<Palette> {
    state().current.read().unwrap().clone()
}

/// `min(4, radius)` for small widgets (pills, icon buttons, inputs).
pub fn small_radius() -> f32 {
    small_of(palette().radius)
}

/// Bold face at `size` points.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn spawn_watcher(ctx: Context) {
    let _ = std::thread::Builder::new()
        .name("theme-watch".into())
        .spawn(move || {
            let mut last = omarchy_signature();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = omarchy_signature();
                if now == last {
                    continue;
                }
                last = now;
                let s = state();
                *s.omarchy.write().unwrap() = load_omarchy().map(Arc::new);
                s.dirty.store(true, Ordering::Release);
                ctx.request_repaint();
            }
        });
}

/// Pick the palette for the current inputs and publish it.
fn resolve(ctx: &Context, pref: ThemePreference) -> Arc<Palette> {
    let s = state();
    let pal = match s.omarchy.read().unwrap().clone() {
        Some(p) => p,
        None => {
            let dark = match pref {
                ThemePreference::Dark => true,
                ThemePreference::Light => false,
                ThemePreference::System => ctx.system_theme() != Some(Theme::Light),
            };
            Arc::new(Palette::fallback(dark))
        }
    };
    *s.current.write().unwrap() = pal.clone();
    *s.applied.lock().unwrap() = Some((pref, ctx.system_theme()));
    pal
}

fn apply(ctx: &Context, pref: ThemePreference) {
    let pal = resolve(ctx, pref);
    let style = Arc::new(build_style(&pal));
    ctx.set_style_of(Theme::Dark, style.clone());
    ctx.set_style_of(Theme::Light, style);
    ctx.set_theme(if pal.dark { Theme::Dark } else { Theme::Light });
    ctx.request_repaint();
}

/// Load fonts and the style, and start watching for Omarchy theme changes.
/// Call once from `App::new`.
pub fn install(ctx: &Context, settings_theme: ThemePreference) {
    ctx.set_fonts(build_fonts());
    *state().omarchy.write().unwrap() = load_omarchy().map(Arc::new);
    apply(ctx, settings_theme);
    if omarchy_dir().is_some() {
        spawn_watcher(ctx.clone());
    }
}

/// Call every frame. Re-applies the style when the watcher flagged a theme
/// change, or (without an Omarchy theme) when the preference changed.
pub fn tick(ctx: &Context, settings_theme: ThemePreference) {
    let s = state();
    if s.dirty.swap(false, Ordering::AcqRel) {
        apply(ctx, settings_theme);
        return;
    }
    let stale = *s.applied.lock().unwrap() != Some((settings_theme, ctx.system_theme()));
    if stale {
        apply(ctx, settings_theme);
    }
}

// ---------------------------------------------------------------------
// Style

fn build_style(p: &Palette) -> Style {
    let mut style = Style::default();
    let r = Rounding::same(p.radius);
    let rs = Rounding::same(small_of(p.radius));

    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.dark_mode = p.dark;
    v.override_text_color = None;
    v.panel_fill = p.bg;
    v.window_fill = p.raised;
    v.extreme_bg_color = p.sunken;
    v.faint_bg_color = mix(p.bg, p.fg, 0.04);
    v.code_bg_color = p.sunken;
    v.hyperlink_color = p.accent;
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_rounding = r;
    v.menu_rounding = r;
    v.window_shadow = small_shadow();
    v.popup_shadow = small_shadow();
    v.striped = false;

    let border = Stroke::new(1.0_f32, p.border);
    let w = &mut v.widgets;

    w.noninteractive.bg_fill = p.surface;
    w.noninteractive.weak_bg_fill = p.surface;
    w.noninteractive.bg_stroke = border;
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.fg);
    w.noninteractive.rounding = r;
    w.noninteractive.expansion = 0.0;

    w.inactive.bg_fill = p.raised;
    w.inactive.weak_bg_fill = p.raised;
    w.inactive.bg_stroke = border;
    w.inactive.fg_stroke = Stroke::new(1.0_f32, p.fg);
    w.inactive.rounding = rs;
    w.inactive.expansion = 0.0;

    let hover_fill = mix(p.raised, p.fg, 0.10);
    w.hovered.bg_fill = hover_fill;
    w.hovered.weak_bg_fill = hover_fill;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, mix(p.border, p.fg, 0.3));
    w.hovered.fg_stroke = Stroke::new(1.5_f32, p.fg);
    w.hovered.rounding = rs;
    w.hovered.expansion = 0.0;

    for wv in [&mut w.active, &mut w.open] {
        wv.bg_fill = p.selection;
        wv.weak_bg_fill = p.selection;
        wv.bg_stroke = Stroke::new(1.0_f32, p.accent);
        wv.fg_stroke = Stroke::new(1.5_f32, p.fg);
        wv.rounding = rs;
        wv.expansion = 0.0;
    }

    style.visuals = v;

    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.window_margin = Margin::same(12.0);
    style.spacing.menu_margin = Margin::same(6.0);

    style.text_styles = [
        (TextStyle::Small, FontId::proportional(11.0)),
        (TextStyle::Body, FontId::proportional(13.0)),
        (TextStyle::Button, FontId::proportional(13.0)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
        (TextStyle::Heading, bold(20.0)),
    ]
    .into();
    style
}

fn small_shadow() -> Shadow {
    Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 12.0,
        spread: 0.0,
        color: Color32::from_black_alpha(100),
    }
}

// ---------------------------------------------------------------------
// Fonts

fn fc_match(pattern: &str) -> Option<Vec<u8>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", pattern])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path.is_empty() {
        return None;
    }
    std::fs::read(path).ok()
}

fn build_fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // egui's own fonts (emoji, symbols) go last, for anything else.
    let defaults = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let mut regular: Vec<String> = Vec::new();
    let mut bold_list: Vec<String> = Vec::new();
    if let Some(bytes) = fc_match("monospace") {
        fonts
            .font_data
            .insert("sys-mono".into(), FontData::from_owned(bytes));
        regular.push("sys-mono".into());
    }
    if let Some(bytes) = fc_match("monospace:bold") {
        fonts
            .font_data
            .insert("sys-mono-bold".into(), FontData::from_owned(bytes));
        bold_list.push("sys-mono-bold".into());
    }
    fonts.font_data.insert(
        "nf-regular".into(),
        FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMonoNerdFont-Regular.ttf"
        )),
    );
    fonts.font_data.insert(
        "nf-bold".into(),
        FontData::from_static(include_bytes!(
            "../assets/fonts/JetBrainsMonoNerdFont-Bold.ttf"
        )),
    );
    regular.push("nf-regular".into());
    bold_list.push("nf-bold".into());
    // Bold falls through to regular glyphs if both bold files lack one.
    bold_list.push("nf-regular".into());
    regular.extend(defaults.iter().cloned());
    bold_list.extend(defaults);

    fonts
        .families
        .insert(FontFamily::Proportional, regular.clone());
    fonts.families.insert(FontFamily::Monospace, regular);
    fonts
        .families
        .insert(FontFamily::Name("bold".into()), bold_list);
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK: &str = r##"
mode = "dark"

accent = "#f38d70"
selection = "#403e41"
muted = "#72696a"
background = "#2c2525"
dark_background = "#211b1b"
darker_background = "#181414"
lighter_background = "#3d2f2a"
foreground = "#e6d9db"
light_foreground = "#c3b7b8"
red = "#fd6883"
yellow = "#f9cc6c"
green = "#adda78"
cyan = "#85dacc"
magenta = "#a8a9eb"
"##;

    #[test]
    fn parses_full_dark_file() {
        let p = Palette::from_colors_toml(DARK, 3.0);
        assert!(p.dark && p.omarchy);
        assert_eq!(p.bg, Color32::from_rgb(0x2c, 0x25, 0x25));
        assert_eq!(p.surface, Color32::from_rgb(0x21, 0x1b, 0x1b));
        assert_eq!(p.sunken, Color32::from_rgb(0x18, 0x14, 0x14));
        assert_eq!(p.raised, Color32::from_rgb(0x3d, 0x2f, 0x2a));
        assert_eq!(p.fg_dim, Color32::from_rgb(0xc3, 0xb7, 0xb8));
        assert_eq!(p.fg_muted, Color32::from_rgb(0x72, 0x69, 0x6a));
        assert_eq!(p.accent, Color32::from_rgb(0xf3, 0x8d, 0x70));
        assert_eq!(p.on_accent, p.bg);
        assert_eq!(p.danger, Color32::from_rgb(0xfd, 0x68, 0x83));
        assert_eq!(p.border, mix(p.bg, p.fg, 0.14));
        assert_eq!(p.radius, 3.0);
    }

    #[test]
    fn missing_keys_fall_back() {
        let p =
            Palette::from_colors_toml("background = \"#101010\"\nforeground = \"#eeeeee\"\n", 0.0);
        let f = Palette::fallback(true);
        assert!(p.dark);
        assert_eq!(p.bg, Color32::from_rgb(0x10, 0x10, 0x10));
        assert_eq!(p.accent, f.accent);
        assert_eq!(p.danger, f.danger);
        // Derived from bg/fg, so distinct from bg.
        assert_ne!(p.raised, p.bg);
        assert_ne!(p.fg_muted, p.fg);

        let empty = Palette::from_colors_toml("", 0.0);
        assert_eq!(empty.bg, f.bg);
        assert!(empty.omarchy);
    }

    #[test]
    fn light_mode_file() {
        let t = "mode = \"light\"\nbackground = \"#fafafa\"\nforeground = \"#222222\" # text\naccent = \"#0066cc\"\n";
        let p = Palette::from_colors_toml(t, 0.0);
        assert!(!p.dark);
        assert_eq!(p.accent, Color32::from_rgb(0, 0x66, 0xcc));
        assert_eq!(p.fg, Color32::from_rgb(0x22, 0x22, 0x22));
        assert_eq!(p.sunken, Color32::WHITE);
    }

    #[test]
    fn mode_inferred_from_background() {
        let p = Palette::from_colors_toml("background = \"#ffffff\"\n", 0.0);
        assert!(!p.dark);
    }

    #[test]
    fn ignores_bad_lines() {
        let t = "# comment\n[section]\nnonsense\nbackground = \"zzz\"\naccent = \"#123456\"\n";
        let map = parse_colors(t);
        assert_eq!(map.len(), 1);
        assert_eq!(map["accent"], Color32::from_rgb(0x12, 0x34, 0x56));
    }

    #[test]
    fn hyprctl_json() {
        let j = r#"{"option": "decoration:rounding", "int": 8, "set": true }"#;
        assert_eq!(parse_hypr_rounding(j), Some(8.0));
        assert_eq!(parse_hypr_rounding("{\"int\": 0}"), Some(0.0));
        assert_eq!(parse_hypr_rounding("not json"), None);
        assert_eq!(parse_hypr_rounding("{\"float\": 1.0}"), None);
    }
}
