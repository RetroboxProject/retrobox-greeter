//! The screen's font, Nunito (as Retrobox's overlay), rasterised with
//! fontdue and drawn with its coverage into premultiplied RGBA, over anything (the opaque frame, or
//! the transparent layers the shadows are made from).

use fontdue::{Font as Face, FontSettings, Metrics};
use std::{collections::HashMap, fs, path::Path, process::Command};
use tiny_skia::Pixmap;

/// Where retrobox-core puts Nunito, at fixed paths because the greeter runs as `lightdm`,
/// before any session, and cannot know where core is installed: its packages (`/usr/share`) and
/// `install.sh` (`/usr/local/share`). Static Regular only: fontdue does not read variable fonts.
const NUNITO: &[&str] = &[
    "/usr/share/retrobox/fonts/Nunito-Regular.ttf",
    "/usr/local/share/retrobox/fonts/Nunito-Regular.ttf",
];
/// When there is no Nunito (retrobox-core is not installed): Noto Sans. Debian and Ubuntu
/// (fonts-noto-core), Fedora (google-noto-sans-fonts, or the variable font), Arch (noto-fonts).
const NOTO: &[&str] = &[
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
];
/// When there is no Noto Sans either.
const FALLBACK: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
];

/// The two weights of the screen's font.
pub struct Fonts {
    pub regular: Font,
    /// The regular one again when the font has no bold file next to it.
    pub bold: Font,
}

/// One weight of it.
pub struct Font {
    face: Face,
    glyphs: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

fn load(path: &str) -> Result<Face, String> {
    let data = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Face::from_bytes(data, FontSettings::default()).map_err(|e| format!("{path}: {e}"))
}

/// The bold file next to a font's: `Name-Bold.ttf` for `Name-Regular.ttf` or `Name.ttf`.
fn bold_sibling(path: &str) -> Option<String> {
    let path = Path::new(path);
    let stem = path.file_stem()?.to_str()?;
    let base = stem.strip_suffix("-Regular").unwrap_or(stem);
    let bold = path.with_file_name(format!("{base}-Bold.{}", path.extension()?.to_str()?));
    bold.is_file().then(|| bold.to_string_lossy().into_owned())
}

/// fontconfig's file for Noto Sans, if it has one by that name.
fn fontconfig_noto() -> Option<String> {
    let out = Command::new("fc-match").args(["-f", "%{file}", "Noto Sans:style=Regular"]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    path.contains("NotoSans").then_some(path)
}

impl Fonts {
    /// `configured` (`font =`) if set, else Nunito (retrobox-core's), else Noto Sans, else
    /// DejaVu or Liberation.
    pub fn new(configured: &str) -> Result<Self, String> {
        let found = |p: &str| load(p).ok().map(|face| (p.to_owned(), face));
        let (path, regular) = if configured.is_empty() {
            NUNITO
                .iter()
                .chain(NOTO)
                .find_map(|p| found(p))
                .or_else(|| fontconfig_noto().and_then(|p| found(&p)))
                .or_else(|| FALLBACK.iter().find_map(|p| found(p)))
                .ok_or("no font found: install retrobox-core or fonts-noto-core, or set `font =` in greeter.ini")?
        } else {
            (configured.to_owned(), load(configured)?)
        };
        let bold = match bold_sibling(&path).and_then(|p| load(&p).ok()) {
            Some(face) => face,
            None => load(&path)?,
        };
        Ok(Self { regular: Font::of(regular), bold: Font::of(bold) })
    }
}

impl Font {
    fn of(face: Face) -> Self {
        Self { face, glyphs: HashMap::new() }
    }

    fn glyph(&mut self, ch: char, px: f32) -> &(Metrics, Vec<u8>) {
        let face = &self.face;
        self.glyphs.entry((ch, px.round() as u32)).or_insert_with(|| face.rasterize(ch, px.round()))
    }

    pub fn measure(&mut self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.glyph(c, px).0.advance_width).sum()
    }

    /// The baseline of a line `line_height` high whose top is at 0: the font's ascent and descent
    /// centred in it, as the overlay's text (cosmic-text) does.
    pub fn baseline(&self, px: f32, line_height: f32) -> f32 {
        let (ascent, descent) = self
            .face
            .horizontal_line_metrics(px.round())
            .map_or((px * 0.8, -px * 0.2), |m| (m.ascent, m.descent));
        (line_height - (ascent - descent)) / 2.0 + ascent
    }

    /// How far above the baseline the middle of the digits' ink is.
    pub fn digits_middle(&mut self, px: f32) -> f32 {
        let m = self.glyph('0', px).0;
        m.ymin as f32 + m.height as f32 / 2.0
    }

    /// Draws `text` with its baseline at `y`, its left at `x`; returns the width drawn.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&mut self, pix: &mut Pixmap, text: &str, px: f32, x: f32, y: f32, rgb: [u8; 3], alpha: f32) -> f32 {
        let (w, h) = (pix.width() as i32, pix.height() as i32);
        let alpha = (alpha.clamp(0.0, 1.0) * 256.0) as u32;
        let mut pen = x;
        for ch in text.chars() {
            let key = (ch, px.round() as u32);
            self.glyph(ch, px);
            let (m, bitmap) = &self.glyphs[&key];
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = y.round() as i32 - m.ymin - m.height as i32;
            let data = pix.data_mut();
            for row in 0..m.height {
                let py = gy + row as i32;
                if py < 0 || py >= h {
                    continue;
                }
                for col in 0..m.width {
                    let pxl = gx + col as i32;
                    let cov = u32::from(bitmap[row * m.width + col]);
                    if cov == 0 || pxl < 0 || pxl >= w {
                        continue;
                    }
                    over(&mut data[(py as usize * w as usize + pxl as usize) * 4..][..4], rgb, (cov * alpha) >> 8);
                }
            }
            pen += m.advance_width;
        }
        pen - x
    }
}

/// `rgb` at opacity `a` (0..=255) over a premultiplied pixel.
pub(crate) fn over(px: &mut [u8], rgb: [u8; 3], a: u32) {
    let rest = 255 - a.min(255);
    for c in 0..3 {
        px[c] = ((u32::from(rgb[c]) * a + u32::from(px[c]) * rest + 127) / 255) as u8;
    }
    px[3] = ((a * 255 + u32::from(px[3]) * rest + 127) / 255) as u8;
}

#[cfg(test)]
mod tests {
    use super::over;

    #[test]
    fn over_is_premultiplied() {
        let mut px = [0, 0, 0, 0];
        over(&mut px, [255, 255, 255], 128);
        assert_eq!(px, [128, 128, 128, 128], "half white on nothing");
        let mut px = [0, 0, 0, 255];
        over(&mut px, [255, 0, 0], 255);
        assert_eq!(px, [255, 0, 0, 255]);
    }
}
