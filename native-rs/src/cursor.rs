//! The agent's pointer: what it looks like, where its click point is, and the
//! bitmap a compositor can draw.
//!
//! A pointer is the most personal part of a UI: what reads clearly on one person's
//! wallpaper is invisible on another's. So the glyph is a setting, swappable at
//! runtime, and every theme declares its own hotspot so switching does not shift
//! where clicks land.
//!
//! The built-in glyphs are rasterized here in pure Rust rather than drawn with a
//! platform's vector API. That is what makes the same five looks available on
//! macOS and Windows, and what makes the drawing testable without a screen.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorKind {
    /// Solid dark arrow with a bright keyline.
    Arrow,
    /// White arrow with a dark thin edge; reads on busy photos.
    Outline,
    /// Round dot with a soft halo.
    Dot,
    /// Hollow ring, smallest visual footprint.
    Ring,
    /// Precise targeting.
    Crosshair,
    /// A custom image file.
    Image,
}

impl CursorKind {
    pub fn name(&self) -> &'static str {
        match self {
            CursorKind::Arrow => "arrow",
            CursorKind::Outline => "outline",
            CursorKind::Dot => "dot",
            CursorKind::Ring => "ring",
            CursorKind::Crosshair => "crosshair",
            CursorKind::Image => "image",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "arrow" => Some(CursorKind::Arrow),
            "outline" => Some(CursorKind::Outline),
            "dot" => Some(CursorKind::Dot),
            "ring" => Some(CursorKind::Ring),
            "crosshair" => Some(CursorKind::Crosshair),
            "image" => Some(CursorKind::Image),
            _ => None,
        }
    }

    /// Every theme name, for the settings tool's `available` list.
    pub fn all() -> Vec<&'static str> {
        vec!["arrow", "outline", "dot", "ring", "crosshair", "image"]
    }
}

/// A cursor appearance.
#[derive(Debug, Clone)]
pub struct CursorTheme {
    pub kind: CursorKind,
    /// Absolute path for `image`; empty otherwise.
    pub image_path: String,
    /// Rendered size of the glyph in points.
    pub width: f64,
    pub height: f64,
    /// Which point of the glyph is the actual click point, in unit coordinates.
    pub hotspot_x: f64,
    pub hotspot_y: f64,
    /// Whether the product chip should be drawn next to the glyph.
    pub shows_label: bool,
}

impl CursorTheme {
    pub fn builtin(kind: CursorKind, scale: f64) -> Self {
        let factor = if (0.5..=4.0).contains(&scale) { scale } else { 1.0 };
        let (w, h, hx, hy, label) = match kind {
            CursorKind::Arrow | CursorKind::Outline => (15.0, 23.0, 0.0, 0.0, true),
            CursorKind::Dot => (16.0, 16.0, 0.5, 0.5, true),
            CursorKind::Ring => (18.0, 18.0, 0.5, 0.5, false),
            CursorKind::Crosshair => (21.0, 21.0, 0.5, 0.5, false),
            CursorKind::Image => (32.0, 32.0, 0.0, 0.0, false),
        };
        CursorTheme {
            kind,
            image_path: String::new(),
            width: w * factor,
            height: h * factor,
            hotspot_x: hx,
            hotspot_y: hy,
            shows_label: label,
        }
    }

    pub fn json(&self) -> serde_json::Value {
        let mut entry = serde_json::json!({
            "kind": self.kind.name(),
            "width": self.width,
            "height": self.height,
            "hotspot": { "x": self.hotspot_x, "y": self.hotspot_y },
            "shows_label": self.shows_label,
        });
        if !self.image_path.is_empty() {
            entry["image_path"] = serde_json::json!(self.image_path);
        }
        entry
    }

    /// The point, in points, that the glyph is drawn from.
    pub fn origin_for_target(&self, x: f64, y: f64) -> (f64, f64) {
        (x - self.width * self.hotspot_x, y - self.height * self.hotspot_y)
    }

    /// Which pixel inside the glyph is the click point.
    pub fn hotspot_pixel(&self, pixel_scale: f64) -> (i64, i64) {
        (
            (self.width * self.hotspot_x * pixel_scale) as i64,
            (self.height * self.hotspot_y * pixel_scale) as i64,
        )
    }
}

/// Persisted cursor preferences, stored next to the access grants so a user can
/// inspect or delete everything Glint remembers in one place.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorPreferences {
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default, rename = "imagePath")]
    pub image_path: String,
    #[serde(default = "default_scale")]
    pub scale: f64,
}

fn default_kind() -> String {
    "arrow".to_string()
}

fn default_scale() -> f64 {
    1.0
}

impl Default for CursorPreferences {
    fn default() -> Self {
        CursorPreferences {
            kind: default_kind(),
            image_path: String::new(),
            scale: 1.0,
        }
    }
}

impl CursorPreferences {
    pub fn load(directory: &std::path::Path) -> Self {
        let path = directory.join("cursor.json");
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<CursorPreferences>(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, directory: &std::path::Path) {
        let path = directory.join("cursor.json");
        if let Err(error) = std::fs::create_dir_all(directory) {
            eprintln!("cursor.json directory failed: {error}");
            return;
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => {
                if let Err(error) = std::fs::write(&path, text) {
                    eprintln!("cursor.json write failed: {error}");
                }
            }
            Err(error) => eprintln!("cursor.json encode failed: {error}"),
        }
    }

    pub fn config_path(&self, directory: &std::path::Path) -> String {
        directory.join("cursor.json").display().to_string()
    }

    /// Resolve the active theme, applying the user's scale.
    pub fn resolved(&self) -> CursorTheme {
        let kind = CursorKind::from_name(&self.kind).unwrap_or(CursorKind::Arrow);
        if kind == CursorKind::Image && !self.image_path.is_empty() {
            let factor = if (0.5..=4.0).contains(&self.scale) { self.scale } else { 1.0 };
            let mut theme = CursorTheme::builtin(CursorKind::Image, 1.0);
            theme.width *= factor;
            theme.height *= factor;
            theme.image_path = self.image_path.clone();
            theme
        } else {
            CursorTheme::builtin(kind, self.scale)
        }
    }
}

/// An RGBA bitmap: row-major, 4 bytes per pixel, straight (non-premultiplied)
/// alpha, top row first.
pub struct Glyph {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Glyph {
    fn new(width: u32, height: u32) -> Self {
        Glyph {
            width,
            height,
            pixels: vec![0; (width as usize) * (height as usize) * 4],
        }
    }

    /// The pixel at (x, y), or transparent black outside the bitmap.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [self.pixels[offset], self.pixels[offset + 1], self.pixels[offset + 2], self.pixels[offset + 3]]
    }

    /// Count pixels whose alpha is above a threshold. Used by the tests to assert
    /// the glyph is actually visible rather than only nominally drawn.
    pub fn opaque_pixels(&self) -> usize {
        self.pixels.chunks(4).filter(|p| p[3] > 128).count()
    }

    /// Blend a source pixel with the existing one, so overlapping shapes stack
    /// instead of the last one winning.
    fn blend(&mut self, x: u32, y: u32, [r, g, b, a]: [u8; 4]) {
        if x >= self.width || y >= self.height || a == 0 {
            return;
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let dst_a = self.pixels[offset + 3] as f64 / 255.0;
        let src_a = a as f64 / 255.0;
        let out_a = src_a + dst_a * (1.0 - src_a);
        if out_a <= 0.0 {
            return;
        }
        for (channel, value) in [r, g, b].into_iter().enumerate() {
            let dst = self.pixels[offset + channel] as f64;
            let src = value as f64;
            let blended = (src * src_a + dst * dst_a * (1.0 - src_a)) / out_a;
            self.pixels[offset + channel] = blended.round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[offset + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

/// The supersampling factor. Four is enough that a 15x23 arrow has a smooth edge
/// on a 2x display without a perceptible cost in a per-cursor operation.
const SUPERSAMPLE: u32 = 4;

/// Rasterize one glyph for a theme.
///
/// Returns `None` only for a custom image that cannot be decoded, which the caller
/// replaces with the arrow so a broken path never leaves the agent invisible.
pub fn rasterize(theme: &CursorTheme, pixel_scale: f64) -> Option<Glyph> {
    let width = ((theme.width * pixel_scale).round() as u32).max(1);
    let height = ((theme.height * pixel_scale).round() as u32).max(1);
    let mut glyph = Glyph::new(width, height);
    let w = width as f64;
    let h = height as f64;

    // Colors, matching the Swift themes so an existing user's memory of the
    // pointer still holds.
    const INK: [u8; 4] = [20, 20, 20, 247];
    const PAPER: [u8; 4] = [255, 255, 255, 255];
    const PAPER_SOFT: [u8; 4] = [255, 255, 255, 242];
    const INK_SOFT: [u8; 4] = [26, 26, 26, 245];
    const EDGE_SOFT: [u8; 4] = [26, 26, 26, 191];

    match theme.kind {
        CursorKind::Arrow | CursorKind::Outline => {
            let (fill, edge, edge_width) = if theme.kind == CursorKind::Arrow {
                (INK, PAPER, 2.6)
            } else {
                (PAPER, EDGE_SOFT, 1.8)
            };
            let path = arrow_points(w, h);
            // The keyline is drawn first and is wider than the fill, so only its
            // outside half survives — that is the outline.
            fill_polygon(&mut glyph, &path, edge, edge_width * pixel_scale);
            fill_polygon(&mut glyph, &path, fill, 0.0);
        }
        CursorKind::Dot => {
            fill_circle(&mut glyph, w / 2.0, h / 2.0, w / 2.0, PAPER_SOFT);
            fill_circle(&mut glyph, w / 2.0, h / 2.0, w / 2.0 * 0.68, INK_SOFT);
        }
        CursorKind::Ring => {
            stroke_circle(&mut glyph, w / 2.0, h / 2.0, w / 2.0 - 1.0, 3.2 * pixel_scale, PAPER);
            stroke_circle(&mut glyph, w / 2.0, h / 2.0, w / 2.0 - 1.0, 1.6 * pixel_scale, INK_SOFT);
        }
        CursorKind::Crosshair => {
            let cx = w / 2.0;
            let cy = h / 2.0;
            let arm = w / 2.0 - 1.0;
            stroke_segment(&mut glyph, (cx, cy - arm), (cx, cy + arm), 3.4 * pixel_scale, PAPER);
            stroke_segment(&mut glyph, (cx - arm, cy), (cx + arm, cy), 3.4 * pixel_scale, PAPER);
            stroke_segment(&mut glyph, (cx, cy - arm), (cx, cy + arm), 1.4 * pixel_scale, INK_SOFT);
            stroke_segment(&mut glyph, (cx - arm, cy), (cx + arm, cy), 1.4 * pixel_scale, INK_SOFT);
        }
        CursorKind::Image => {
            // Loaded by the platform, which knows how to decode an image. The
            // fallback keeps the contract explicit rather than returning an
            // empty bitmap that would hide the agent.
            return None;
        }
    }
    Some(glyph)
}

/// The classic pointer silhouette, in points inside the glyph box.
fn arrow_points(w: f64, h: f64) -> Vec<(f64, f64)> {
    vec![
        (0.5, 0.5),
        (0.5, h * 0.80),
        (w * 0.28, h * 0.62),
        (w * 0.44, h * 0.98),
        (w * 0.60, h * 0.90),
        (w * 0.44, h * 0.56),
        (w * 0.82, h * 0.56),
    ]
}

/// Point-in-polygon with a nonzero winding test, sampled on a supersampled grid.
fn fill_polygon(glyph: &mut Glyph, points: &[(f64, f64)], color: [u8; 4], grow: f64) {
    let width = glyph.width;
    let height = glyph.height;
    for y in 0..height {
        for x in 0..width {
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f64 + (sx as f64 + 0.5) / SUPERSAMPLE as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / SUPERSAMPLE as f64;
                    if point_in_polygon(px, py, points, grow) {
                        covered += 1;
                    }
                }
            }
            let total = SUPERSAMPLE * SUPERSAMPLE;
            if covered == 0 {
                continue;
            }
            let coverage = covered as f64 / total as f64;
            let alpha = (color[3] as f64 * coverage).round() as u8;
            glyph.blend(x, y, [color[0], color[1], color[2], alpha]);
        }
    }
}

fn point_in_polygon(x: f64, y: f64, points: &[(f64, f64)], grow: f64) -> bool {
    // A cheap way to widen a shape: test the point itself plus four points pushed
    // outward by `grow`. It is not a true offset curve, but for a cursor glyph it
    // reads as a 1-2px keyline, which is all that is wanted.
    if grow > 0.0 {
        let offsets = [(0.0, 0.0), (grow, 0.0), (-grow, 0.0), (0.0, grow), (0.0, -grow)];
        for (dx, dy) in offsets {
            if raw_inside(x + dx, y + dy, points) {
                return true;
            }
        }
        return false;
    }
    raw_inside(x, y, points)
}

fn raw_inside(x: f64, y: f64, points: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = points.len() - 1;
    for i in 0..points.len() {
        let (xi, yi) = points[i];
        let (xj, yj) = points[j];
        // Half-open rule: a vertex is counted once, so shared edges do not double.
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn fill_circle(glyph: &mut Glyph, cx: f64, cy: f64, radius: f64, color: [u8; 4]) {
    let width = glyph.width;
    let height = glyph.height;
    for y in 0..height {
        for x in 0..width {
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f64 + (sx as f64 + 0.5) / SUPERSAMPLE as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / SUPERSAMPLE as f64;
                    if (px - cx).powi(2) + (py - cy).powi(2) <= radius * radius {
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let coverage = covered as f64 / (SUPERSAMPLE * SUPERSAMPLE) as f64;
            let alpha = (color[3] as f64 * coverage).round() as u8;
            glyph.blend(x, y, [color[0], color[1], color[2], alpha]);
        }
    }
}

fn stroke_circle(glyph: &mut Glyph, cx: f64, cy: f64, radius: f64, width: f64, color: [u8; 4]) {
    let width_px = glyph.width;
    let height_px = glyph.height;
    for y in 0..height_px {
        for x in 0..width_px {
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f64 + (sx as f64 + 0.5) / SUPERSAMPLE as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / SUPERSAMPLE as f64;
                    let distance = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                    if (distance - radius).abs() <= width / 2.0 {
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let coverage = covered as f64 / (SUPERSAMPLE * SUPERSAMPLE) as f64;
            let alpha = (color[3] as f64 * coverage).round() as u8;
            glyph.blend(x, y, [color[0], color[1], color[2], alpha]);
        }
    }
}

fn stroke_segment(glyph: &mut Glyph, from: (f64, f64), to: (f64, f64), width: f64, color: [u8; 4]) {
    let width_px = glyph.width;
    let height_px = glyph.height;
    let (x1, y1) = from;
    let (x2, y2) = to;
    let dx = x2 - x1;
    let dy = y2 - y1;
    let length_sq = dx * dx + dy * dy;
    for y in 0..height_px {
        for x in 0..width_px {
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f64 + (sx as f64 + 0.5) / SUPERSAMPLE as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / SUPERSAMPLE as f64;
                    let t = if length_sq > 0.0 {
                        (((px - x1) * dx + (py - y1) * dy) / length_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let nearest = (x1 + t * dx, y1 + t * dy);
                    let distance = ((px - nearest.0).powi(2) + (py - nearest.1).powi(2)).sqrt();
                    if distance <= width / 2.0 {
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let coverage = covered as f64 / (SUPERSAMPLE * SUPERSAMPLE) as f64;
            let alpha = (color[3] as f64 * coverage).round() as u8;
            glyph.blend(x, y, [color[0], color[1], color[2], alpha]);
        }
    }
}

/// The "this window is being operated" capsule, drawn as an RGBA bitmap.
///
/// Painted here rather than assembled from layers so it is testable without a screen
/// and looks identical on both platforms: an accent pill, a pulsing dot, and the label
/// text is composited by the platform on top. The geometry is the Swift badge's, so a
/// user who saw the earlier version sees the same thing.
pub fn badge_bitmap(width: u32, height: u32) -> Glyph {
    let mut glyph = Glyph::new(width, height);
    // Accent, from the Swift badge: a calm blue that reads on light and dark chrome.
    const ACCENT: [u8; 4] = [26, 115, 250, 245];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    let radius = height as f64 / 2.0;
    // A rounded capsule is a rectangle with a semicircle at each end. Drawing it as
    // the union of one rect and two circles keeps the edge smooth without a path
    // rasterizer.
    for y in 0..height {
        for x in 0..width {
            let mut covered = 0u32;
            for sy in 0..SUPERSAMPLE {
                for sx in 0..SUPERSAMPLE {
                    let px = x as f64 + (sx as f64 + 0.5) / SUPERSAMPLE as f64;
                    let py = y as f64 + (sy as f64 + 0.5) / SUPERSAMPLE as f64;
                    let in_body = px >= radius && px <= width as f64 - radius;
                    let left = (px - radius).powi(2) + (py - radius).powi(2) <= radius * radius;
                    let right = (px - (width as f64 - radius)).powi(2)
                        + (py - radius).powi(2) <= radius * radius;
                    if in_body || left || right {
                        covered += 1;
                    }
                }
            }
            if covered == 0 {
                continue;
            }
            let coverage = covered as f64 / (SUPERSAMPLE * SUPERSAMPLE) as f64;
            let alpha = (ACCENT[3] as f64 * coverage).round() as u8;
            glyph.blend(x, y, [ACCENT[0], ACCENT[1], ACCENT[2], alpha]);
        }
    }

    // The dot: 7px, vertically centred, 8px in from the left.
    let dot_radius = height as f64 * 0.16;
    let dot_cx = height as f64 / 2.0 + 1.0;
    let dot_cy = height as f64 / 2.0;
    fill_circle(&mut glyph, dot_cx, dot_cy, dot_radius, WHITE);
    glyph
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_is_a_rounded_capsule_with_a_dot() {
        let glyph = badge_bitmap(96, 22);
        assert_eq!((glyph.width, glyph.height), (96, 22));
        // The middle must be filled: that is the body of the capsule.
        let middle = glyph.pixel(48, 11);
        assert!(middle[3] > 200, "capsule body is not opaque: {middle:?}");
        // The corner must be transparent: that is what makes it a capsule, and a
        // square badge over a title bar looks like a bug.
        assert_eq!(glyph.pixel(1, 1)[3], 0, "corner should be transparent");
        // The dot must be white against the accent.
        let dot = glyph.pixel(dot_cx_px(22), 11);
        assert!(dot[0] > 200 && dot[1] > 200 && dot[2] > 200, "dot missing: {dot:?}");
    }

    fn dot_cx_px(height: u32) -> u32 {
        (height as f64 / 2.0 + 1.0) as u32
    }

    #[test]
    fn every_builtin_theme_draws_something() {
        for kind in [CursorKind::Arrow, CursorKind::Outline, CursorKind::Dot,
                     CursorKind::Ring, CursorKind::Crosshair] {
            let theme = CursorTheme::builtin(kind, 1.0);
            let glyph = rasterize(&theme, 2.0).expect("builtin glyph");
            assert!(
                glyph.opaque_pixels() > 20,
                "{} drew only {} opaque pixels",
                kind.name(), glyph.opaque_pixels()
            );
        }
    }

    #[test]
    fn the_arrow_has_a_bright_keyline_around_a_dark_fill() {
        // The user rejected two earlier glyphs for being invisible or unoutlined,
        // so this asserts both colours are actually present.
        let theme = CursorTheme::builtin(CursorKind::Arrow, 1.0);
        let glyph = rasterize(&theme, 2.0).expect("arrow glyph");
        let dark = glyph.pixels.chunks(4)
            .filter(|p| p[3] > 128 && p[0] < 60 && p[1] < 60 && p[2] < 60)
            .count();
        let light = glyph.pixels.chunks(4)
            .filter(|p| p[3] > 128 && p[0] > 200 && p[1] > 200 && p[2] > 200)
            .count();
        assert!(dark > 100, "only {dark} dark pixels");
        assert!(light > 20, "only {light} keyline pixels");
    }

    #[test]
    fn switching_themes_keeps_the_hotspot_under_the_click_point() {
        let arrow = CursorTheme::builtin(CursorKind::Arrow, 1.0);
        let ring = CursorTheme::builtin(CursorKind::Ring, 1.0);
        let target = (400.0, 300.0);
        let arrow_origin = arrow.origin_for_target(target.0, target.1);
        let ring_origin = ring.origin_for_target(target.0, target.1);
        // Arrow hotspot is at its top-left; ring's is its centre.
        assert_eq!(arrow_origin, target);
        assert_eq!(
            (ring_origin.0 + ring.width / 2.0, ring_origin.1 + ring.height / 2.0),
            target
        );
    }

    #[test]
    fn preferences_round_trip_through_the_file() {
        let dir = std::env::temp_dir().join(format!("glint-cursor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let prefs = CursorPreferences { kind: "ring".into(), image_path: "/tmp/x.png".into(), scale: 1.5 };
        prefs.save(&dir);
        let loaded = CursorPreferences::load(&dir);
        assert_eq!(loaded.kind, "ring");
        assert_eq!(loaded.scale, 1.5);
        assert_eq!(loaded.resolved().kind, CursorKind::Ring);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unknown_theme_name_falls_back_to_the_arrow() {
        let prefs = CursorPreferences { kind: "nonsense".into(), ..Default::default() };
        assert_eq!(prefs.resolved().kind, CursorKind::Arrow);
    }
}
