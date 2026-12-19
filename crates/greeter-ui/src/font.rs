//! The screen's font, Nunito Sans (as Retrobox's overlay), rasterised with
//! fontdue and drawn with its coverage into premultiplied RGBA, over anything (the opaque frame, or
//! the transparent layers the shadows are made from).

use fontdue::{Font as Face, FontSettings, Metrics};
use std::{collections::HashMap, fs, process::Command};
use tiny_skia::Pixmap;

/// Where retrobox-core puts Nunito Sans, at fixed paths because the greeter runs as `lightdm`,
/// before any session, and cannot know where core is installed: its packages (`/usr/share`) and
/// `install.sh` (`/usr/local/share`). Static Regular only: fontdue does not read variable fonts.
const NUNITO: &[&str] = &[
    "/usr/share/retrobox/fonts/NunitoSans-Regular.ttf",
    "/usr/local/share/retrobox/fonts/NunitoSans-Regular.ttf",
];
/// When there is no Nunito Sans (retrobox-core is not installed): Noto Sans. Debian and Ubuntu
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

pub struct Font {
    face: Face,
    glyphs: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

fn load(path: &str) -> Result<Face, String> {
    let data = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    Face::from_bytes(data, FontSettings::default()).map_err(|e| format!("{path}: {e}"))
}

/// fontconfig's file for Noto Sans, if it has one by that name.
fn fontconfig_noto() -> Option<String> {
    let out = Command::new("fc-match").args(["-f", "%{file}", "Noto Sans:style=Regular"]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?;
    path.contains("NotoSans").then_some(path)
}

impl Font {
    /// `configured` (`font =`) if set, else Nunito Sans (retrobox-core's), else Noto Sans, else
    /// DejaVu or Liberation.
    pub fn new(configured: &str) -> Result<Self, String> {
        let face = if configured.is_empty() {
            NUNITO
                .iter()
                .chain(NOTO)
                .find_map(|p| load(p).ok())
                .or_else(|| fontconfig_noto().and_then(|p| load(&p).ok()))
                .or_else(|| FALLBACK.iter().find_map(|p| load(p).ok()))
                .ok_or("no font found: install retrobox-core or fonts-noto-core, or set `font =` in greeter.ini")?
        } else {
            load(configured)?
        };
        Ok(Self { face, glyphs: HashMap::new() })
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
