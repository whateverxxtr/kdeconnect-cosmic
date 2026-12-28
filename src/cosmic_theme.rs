use eframe::egui::{self, Color32, Rounding, Stroke, Vec2, Visuals};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct CosmicPalette {
    pub is_dark: bool,

    pub bg_base: Color32,
    pub bg_on: Color32,
    pub bg_divider: Color32,

    pub primary_base: Color32,
    pub primary_on: Color32,
    pub primary_divider: Color32,

    pub secondary_base: Color32,
    pub secondary_on: Color32,

    pub accent_base: Color32,
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
    pub accent_on: Color32,

    pub button_base: Color32,
    pub button_hover: Color32,
    pub button_pressed: Color32,
    pub button_on: Color32,

    pub success: Color32,
    pub warning: Color32,
    pub destructive: Color32,

    pub radius_xs: f32,
    pub radius_s: f32,
    pub radius_m: f32,
    pub radius_l: f32,
}

impl CosmicPalette {
    pub fn default_dark() -> Self {
        Self {
            is_dark: true,
            bg_base: Color32::from_rgb(27, 27, 27),
            bg_on: Color32::from_rgb(235, 235, 235),
            bg_divider: Color32::from_rgb(56, 56, 56),

            primary_base: Color32::from_rgb(38, 38, 38),
            primary_on: Color32::from_rgb(245, 245, 245),
            primary_divider: Color32::from_rgb(68, 68, 68),

            secondary_base: Color32::from_rgb(51, 51, 51),
            secondary_on: Color32::from_rgb(220, 220, 220),

            accent_base: Color32::from_rgb(148, 235, 235),
            accent_hover: Color32::from_rgb(122, 212, 212),
            accent_pressed: Color32::from_rgb(95, 185, 185),
            accent_on: Color32::from_rgb(18, 28, 28),

            button_base: Color32::from_rgb(58, 58, 58),
            button_hover: Color32::from_rgb(74, 74, 74),
            button_pressed: Color32::from_rgb(46, 46, 46),
            button_on: Color32::from_rgb(240, 240, 240),

            success: Color32::from_rgb(146, 207, 156),
            warning: Color32::from_rgb(247, 224, 98),
            destructive: Color32::from_rgb(253, 161, 160),

            radius_xs: 4.0,
            radius_s: 8.0,
            radius_m: 12.0,
            radius_l: 16.0,
        }
    }

    pub fn default_light() -> Self {
        Self {
            is_dark: false,
            bg_base: Color32::from_rgb(244, 244, 244),
            bg_on: Color32::from_rgb(28, 28, 28),
            bg_divider: Color32::from_rgb(214, 214, 214),

            primary_base: Color32::from_rgb(255, 255, 255),
            primary_on: Color32::from_rgb(24, 24, 24),
            primary_divider: Color32::from_rgb(224, 224, 224),

            secondary_base: Color32::from_rgb(232, 232, 232),
            secondary_on: Color32::from_rgb(45, 45, 45),

            accent_base: Color32::from_rgb(0, 103, 110),
            accent_hover: Color32::from_rgb(0, 122, 130),
            accent_pressed: Color32::from_rgb(0, 86, 92),
            accent_on: Color32::from_rgb(255, 255, 255),

            button_base: Color32::from_rgb(230, 230, 230),
            button_hover: Color32::from_rgb(214, 214, 214),
            button_pressed: Color32::from_rgb(198, 198, 198),
            button_on: Color32::from_rgb(24, 24, 24),

            success: Color32::from_rgb(38, 134, 65),
            warning: Color32::from_rgb(168, 118, 0),
            destructive: Color32::from_rgb(186, 42, 42),

            radius_xs: 4.0,
            radius_s: 8.0,
            radius_m: 12.0,
            radius_l: 16.0,
        }
    }

    pub fn muted_text(&self) -> Color32 {
        blend(self.primary_on, self.primary_base, 0.42)
    }

    pub fn apply_to_egui(&self, ctx: &egui::Context) {
        let mut visuals = if self.is_dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        visuals.override_text_color = Some(self.bg_on);
        visuals.panel_fill = self.bg_base;
        visuals.window_fill = self.primary_base;
        visuals.extreme_bg_color = self.secondary_base;
        visuals.faint_bg_color = self.primary_base;
        visuals.window_rounding = Rounding::same(self.radius_m);
        visuals.window_stroke = Stroke::new(1.0_f32, self.bg_divider);

        visuals.selection.bg_fill = self.accent_base;
        visuals.selection.stroke = Stroke::new(1.0_f32, self.accent_on);

        let r_btn = Rounding::same(self.radius_s);

        visuals.widgets.noninteractive.bg_fill = self.primary_base;
        visuals.widgets.noninteractive.weak_bg_fill = self.primary_base;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, self.bg_divider);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, self.bg_on);
        visuals.widgets.noninteractive.rounding = r_btn;

        visuals.widgets.inactive.bg_fill = self.button_base;
        visuals.widgets.inactive.weak_bg_fill = self.button_base;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, self.primary_divider);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, self.button_on);
        visuals.widgets.inactive.rounding = r_btn;

        visuals.widgets.hovered.bg_fill = self.button_hover;
        visuals.widgets.hovered.weak_bg_fill = self.button_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, self.accent_base);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, self.button_on);
        visuals.widgets.hovered.rounding = r_btn;

        visuals.widgets.active.bg_fill = self.button_pressed;
        visuals.widgets.active.weak_bg_fill = self.button_pressed;
        visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, self.accent_base);
        visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, self.button_on);
        visuals.widgets.active.rounding = r_btn;

        visuals.widgets.open.bg_fill = self.secondary_base;
        visuals.widgets.open.weak_bg_fill = self.secondary_base;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, self.accent_base);
        visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, self.primary_on);
        visuals.widgets.open.rounding = r_btn;

        let mut style = (*ctx.style()).clone();
        style.visuals = visuals;
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.window_margin = egui::Margin::same(12.0);
        ctx.set_style(style);
    }
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let inv = 1.0 - t;
    Color32::from_rgb(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
    )
}

fn cosmic_config_dir() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".config")
        })
        .join("cosmic")
}

fn read_is_dark(cosmic_dir: &Path) -> bool {
    let candidates = [
        cosmic_dir.join("com.system76.CosmicTheme.Mode/v1/is_dark"),
        cosmic_dir.join("com.system76.CosmicTheme.Mode/v2/is_dark"),
    ];
    for p in candidates {
        if let Ok(text) = fs::read_to_string(p) {
            let trimmed = text.trim();
            if trimmed == "true" {
                return true;
            }
            if trimmed == "false" {
                return false;
            }
        }
    }
    true
}

fn read_theme_file(cosmic_dir: &Path, is_dark: bool, name: &str) -> Option<String> {
    let mode = if is_dark { "Dark" } else { "Light" };
    let v2 = cosmic_dir
        .join(format!("com.system76.CosmicTheme.{mode}/v2"))
        .join(name);
    if let Ok(s) = fs::read_to_string(&v2) {
        return Some(s);
    }
    let v1 = cosmic_dir
        .join(format!("com.system76.CosmicTheme.{mode}/v1"))
        .join(name);
    fs::read_to_string(&v1).ok()
}

fn extract_top_level_field(ron: &str, field: &str) -> Option<String> {
    let bytes = ron.as_bytes();
    let mut depth: i32 = 0;
    let mut in_str = false;
    let mut i = 0;

    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '"' {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if in_str {
            if ch == '\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if ch == '(' || ch == '[' || ch == '{' {
            depth += 1;
            i += 1;
            continue;
        }
        if ch == ')' || ch == ']' || ch == '}' {
            depth -= 1;
            i += 1;
            continue;
        }

        if depth == 1 && ron[i..].starts_with(field) {
            let prev_ok = i == 0 || {
                let p = bytes[i - 1] as char;
                !p.is_ascii_alphanumeric() && p != '_'
            };
            let after_key = i + field.len();
            if prev_ok && after_key < bytes.len() {
                let rest = &ron[after_key..];
                let trimmed = rest.trim_start();
                if let Some(after_colon) = trimmed.strip_prefix(':') {
                    let val_start = after_colon.trim_start();
                    return Some(take_ron_value(val_start));
                }
            }
        }
        i += 1;
    }
    None
}

fn take_ron_value(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut end = bytes.len();

    for (idx, &b) in bytes.iter().enumerate() {
        let ch = b as char;
        if ch == '"' {
            in_str = !in_str;
            continue;
        }
        if in_str {
            continue;
        }
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                if depth == 0 {
                    end = idx;
                    break;
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                end = idx;
                break;
            }
            _ => {}
        }
    }
    s[..end].trim().to_string()
}

fn parse_ron_color(val: &str) -> Option<Color32> {
    let v = val.trim();

    if let Some(hex_start) = v.find('#') {
        let hex: String = v[hex_start + 1..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if hex.len() == 8 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            return Some(Color32::from_rgba_unmultiplied(r, g, b, a));
        } else if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some(Color32::from_rgb(r, g, b));
        }
    }

    let r = parse_named_f32(v, "red")?;
    let g = parse_named_f32(v, "green")?;
    let b = parse_named_f32(v, "blue")?;
    let a = parse_named_f32(v, "alpha").unwrap_or(1.0);
    Some(Color32::from_rgba_unmultiplied(
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (a.clamp(0.0, 1.0) * 255.0).round() as u8,
    ))
}

fn parse_named_f32(text: &str, name: &str) -> Option<f32> {
    let idx = text.find(name)?;
    let rest = &text[idx + name.len()..];
    let after_colon = rest.trim_start().strip_prefix(':')?;
    let num: String = after_colon
        .trim_start()
        .chars()
        .take_while(|c| {
            c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+' || *c == 'e' || *c == 'E'
        })
        .collect();
    num.parse::<f32>().ok()
}

fn parse_first_tuple_f32(val: &str) -> Option<f32> {
    let trimmed = val
        .trim()
        .trim_start_matches('(')
        .trim_start_matches('[')
        .trim();
    let num: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse::<f32>().ok()
}

fn opaque_or_fallback(c: Color32, fallback: Color32) -> Color32 {
    if c.a() < 16 {
        fallback
    } else {
        Color32::from_rgb(c.r(), c.g(), c.b())
    }
}

fn contrast_text(bg: Color32) -> Color32 {
    let luma = 0.299 * (bg.r() as f32) + 0.587 * (bg.g() as f32) + 0.114 * (bg.b() as f32);
    if luma > 145.0 {
        Color32::from_rgb(18, 18, 18)
    } else {
        Color32::WHITE
    }
}

pub fn load_cosmic_palette() -> CosmicPalette {
    let dir = cosmic_config_dir();
    let is_dark = read_is_dark(&dir);
    let mut p = if is_dark {
        CosmicPalette::default_dark()
    } else {
        CosmicPalette::default_light()
    };

    if let Some(bg) = read_theme_file(&dir, is_dark, "background") {
        if let Some(c) = extract_top_level_field(&bg, "base").and_then(|v| parse_ron_color(&v)) {
            p.bg_base = opaque_or_fallback(c, p.bg_base);
        }
        if let Some(c) = extract_top_level_field(&bg, "on").and_then(|v| parse_ron_color(&v)) {
            p.bg_on = opaque_or_fallback(c, p.bg_on);
        }
        if let Some(c) = extract_top_level_field(&bg, "divider").and_then(|v| parse_ron_color(&v)) {
            p.bg_divider = blend(opaque_or_fallback(c, p.bg_divider), p.bg_base, 0.35);
        }
    }

    if let Some(pr) = read_theme_file(&dir, is_dark, "primary") {
        if let Some(c) = extract_top_level_field(&pr, "base").and_then(|v| parse_ron_color(&v)) {
            p.primary_base = opaque_or_fallback(c, p.primary_base);
        }
        if let Some(c) = extract_top_level_field(&pr, "on").and_then(|v| parse_ron_color(&v)) {
            p.primary_on = opaque_or_fallback(c, p.primary_on);
        }
        if let Some(c) = extract_top_level_field(&pr, "divider").and_then(|v| parse_ron_color(&v)) {
            p.primary_divider = blend(opaque_or_fallback(c, p.primary_divider), p.primary_base, 0.35);
        }
    }

    if let Some(sec) = read_theme_file(&dir, is_dark, "secondary") {
        if let Some(c) = extract_top_level_field(&sec, "base").and_then(|v| parse_ron_color(&v)) {
            p.secondary_base = opaque_or_fallback(c, p.secondary_base);
        }
        if let Some(c) = extract_top_level_field(&sec, "on").and_then(|v| parse_ron_color(&v)) {
            p.secondary_on = opaque_or_fallback(c, p.secondary_on);
        }
    }

    if let Some(acc) = read_theme_file(&dir, is_dark, "accent") {
        if let Some(c) = extract_top_level_field(&acc, "base").and_then(|v| parse_ron_color(&v)) {
            p.accent_base = opaque_or_fallback(c, p.accent_base);
        }
        if let Some(c) = extract_top_level_field(&acc, "hover").and_then(|v| parse_ron_color(&v)) {
            p.accent_hover = opaque_or_fallback(c, p.accent_hover);
        } else {
            p.accent_hover = blend(p.accent_base, p.primary_on, 0.12);
        }
        if let Some(c) = extract_top_level_field(&acc, "pressed").and_then(|v| parse_ron_color(&v)) {
            p.accent_pressed = opaque_or_fallback(c, p.accent_pressed);
        } else {
            p.accent_pressed = blend(p.accent_base, p.bg_base, 0.2);
        }
        if let Some(c) = extract_top_level_field(&acc, "on").and_then(|v| parse_ron_color(&v)) {
            p.accent_on = opaque_or_fallback(c, p.accent_on);
        } else {
            p.accent_on = contrast_text(p.accent_base);
        }
    } else {
        let mode = if is_dark { "Dark" } else { "Light" };
        let b_path = dir.join(format!("com.system76.CosmicTheme.{mode}.Builder/v2/accent"));
        if let Ok(raw) = fs::read_to_string(b_path) {
            if let Some(c) = parse_ron_color(&raw) {
                p.accent_base = opaque_or_fallback(c, p.accent_base);
                p.accent_hover = blend(p.accent_base, p.primary_on, 0.12);
                p.accent_pressed = blend(p.accent_base, p.bg_base, 0.2);
                p.accent_on = contrast_text(p.accent_base);
            }
        }
    }

    if let Some(btn) = read_theme_file(&dir, is_dark, "button") {
        if let Some(c) = extract_top_level_field(&btn, "base").and_then(|v| parse_ron_color(&v)) {
            p.button_base = opaque_or_fallback(c, p.button_base);
        }
        if let Some(c) = extract_top_level_field(&btn, "hover").and_then(|v| parse_ron_color(&v)) {
            p.button_hover = opaque_or_fallback(c, p.button_hover);
        }
        if let Some(c) = extract_top_level_field(&btn, "pressed").and_then(|v| parse_ron_color(&v)) {
            p.button_pressed = opaque_or_fallback(c, p.button_pressed);
        }
        if let Some(c) = extract_top_level_field(&btn, "on").and_then(|v| parse_ron_color(&v)) {
            p.button_on = opaque_or_fallback(c, p.button_on);
        }
    }

    if let Some(s) = read_theme_file(&dir, is_dark, "success") {
        if let Some(c) = extract_top_level_field(&s, "base").and_then(|v| parse_ron_color(&v)) {
            p.success = opaque_or_fallback(c, p.success);
        }
    }
    if let Some(w) = read_theme_file(&dir, is_dark, "warning") {
        if let Some(c) = extract_top_level_field(&w, "base").and_then(|v| parse_ron_color(&v)) {
            p.warning = opaque_or_fallback(c, p.warning);
        }
    }
    if let Some(d) = read_theme_file(&dir, is_dark, "destructive") {
        if let Some(c) = extract_top_level_field(&d, "base").and_then(|v| parse_ron_color(&v)) {
            p.destructive = opaque_or_fallback(c, p.destructive);
        }
    }

    if let Some(radii) = read_theme_file(&dir, is_dark, "corner_radii") {
        if let Some(v) =
            extract_top_level_field(&radii, "radius_xs").and_then(|s| parse_first_tuple_f32(&s))
        {
            p.radius_xs = v.clamp(0.0, 12.0);
        }
        if let Some(v) =
            extract_top_level_field(&radii, "radius_s").and_then(|s| parse_first_tuple_f32(&s))
        {
            p.radius_s = v.clamp(0.0, 16.0);
        }
        if let Some(v) =
            extract_top_level_field(&radii, "radius_m").and_then(|s| parse_first_tuple_f32(&s))
        {
            p.radius_m = v.clamp(0.0, 20.0);
        }
        if let Some(v) =
            extract_top_level_field(&radii, "radius_l").and_then(|s| parse_first_tuple_f32(&s))
        {
            p.radius_l = v.clamp(0.0, 24.0);
        }
    }

    p
}

pub fn spawn_theme_watcher(ctx: egui::Context) -> Arc<RwLock<CosmicPalette>> {
    let initial = load_cosmic_palette();
    initial.apply_to_egui(&ctx);
    let shared = Arc::new(RwLock::new(initial));
    let shared_bg = shared.clone();

    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(350));
        let latest = load_cosmic_palette();
        let changed = {
            let guard = shared_bg.read().unwrap();
            *guard != latest
        };
        if changed {
            if let Ok(mut guard) = shared_bg.write() {
                *guard = latest;
            }
            ctx.request_repaint();
        }
    });

    shared
}

pub fn configure_cosmic_fonts(ctx: &egui::Context) {
    let font_candidates = [
        "/usr/share/fonts/open-sans/OpenSans-Regular.ttf",
        "/usr/share/fonts/TTF/OpenSans-Regular.ttf",
        "/usr/share/fonts/fira-sans/FiraSans-Regular.ttf",
        "/usr/share/fonts/OTF/FiraSans-Regular.otf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];

    for path in font_candidates {
        if let Ok(bytes) = fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cosmic_system".to_owned(),
                egui::FontData::from_owned(bytes),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cosmic_system".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}
