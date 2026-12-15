//! OpenType metrics, glyph selection, and kerning.

use super::*;

impl Fonts {
    pub(super) fn units_per_em(font: &FontRef<'static>) -> f32 {
        font.head()
            .map(|header| header.units_per_em() as f32)
            .unwrap_or(1000.0)
    }

    /// Access OpenType `MATH` table constants from `STIXTwoMath-Regular.ttf`.
    pub fn constants(&self) -> &MathConstants {
        &self.constants
    }

    /// Access radical variants and assembly information for `\u{221A}`.
    pub fn radical_info(&self) -> &RadicalInfo {
        &self.radical_info
    }

    /// Access the vertical OpenType MATH assembly for the integral stem.
    pub(in crate::render) fn integral_assembly(&self) -> Option<&RadicalAssembly> {
        self.integral_assembly.as_ref()
    }

    /// Access optical size alternates map extracted from OpenType GSUB `ssty` feature.
    pub fn ssty_map(&self) -> &HashMap<u16, (u16, u16)> {
        &self.ssty_map
    }

    /// Look up optical size alternate glyph index in STIX Two Math font for script styles.
    ///
    /// - `level == 1`: Script style (`.ssty`)
    /// - `level >= 2`: ScriptScript style (`.ssty2`)
    /// - `level == 0`: returns the original glyph ID unchanged.
    pub fn ssty_glyph(&self, gid: u16, level: u8) -> u16 {
        match level {
            1 => self.ssty_map.get(&gid).map(|(s1, _)| *s1).unwrap_or(gid),
            2.. => self.ssty_map.get(&gid).map(|(_, s2)| *s2).unwrap_or(gid),
            _ => gid,
        }
    }

    /// Convert character and style to the appropriate Unicode Mathematical character in STIX Two Math.
    pub fn to_math_char(style: MathStyle, ch: char) -> char {
        if style == MathStyle::Variable {
            if ch == 'h' {
                '\u{210E}' // Planck constant h
            } else if ch.is_ascii_lowercase() {
                char::from_u32(0x1D44E + (ch as u32 - 'a' as u32)).unwrap_or(ch)
            } else if ch.is_ascii_uppercase() {
                char::from_u32(0x1D434 + (ch as u32 - 'A' as u32)).unwrap_or(ch)
            } else {
                ch
            }
        } else if style == MathStyle::LcGreek && ('\u{03B1}'..='\u{03C9}').contains(&ch) {
            char::from_u32(ch as u32 + 0x1D34B).unwrap_or(ch)
        } else {
            ch
        }
    }

    /// Look up glyph index in STIX Two Math font.
    pub fn glyph_id_for_math(&self, style: MathStyle, ch: char) -> Option<u16> {
        self.glyph_id_for_math_styled(style, ch, 0)
    }

    /// Look up glyph index in STIX Two Math font, optionally substituting optical size variant.
    pub fn glyph_id_for_math_styled(&self, style: MathStyle, ch: char, ssty: u8) -> Option<u16> {
        let math_ch = Self::to_math_char(style, ch);
        let charmap = Charmap::new(&self.math);
        let base_gid = charmap
            .map(math_ch)
            .filter(|&g| g != GlyphId::NOTDEF)
            .or_else(|| charmap.map(ch).filter(|&g| g != GlyphId::NOTDEF))?;
        let base_u16 = u16::try_from(base_gid.to_u32()).ok()?;
        if ssty > 0 {
            Some(self.ssty_glyph(base_u16, ssty))
        } else {
            Some(base_u16)
        }
    }

    /// Retrieve the italic correction (in pixels) for `ch` under `style` at `em_px`.
    pub fn italic_correction(&self, style: MathStyle, ch: char, em_px: f32) -> f32 {
        self.italic_correction_styled(style, ch, em_px, 0)
    }

    /// Retrieve the italic correction (in pixels) for `ch` under `style` at `em_px`,
    /// accounting for script optical alternate glyphs if `ssty > 0`.
    pub fn italic_correction_styled(
        &self,
        style: MathStyle,
        ch: char,
        em_px: f32,
        ssty: u8,
    ) -> f32 {
        let base_gid = self.glyph_id_for_math(style, ch);
        let eff_gid = if ssty > 0 {
            base_gid.map(|g| self.ssty_glyph(g, ssty))
        } else {
            base_gid
        };

        let upem = Self::units_per_em(&self.math);
        if let Ok(math) = self.math.math() {
            if let Ok(gi) = math.math_glyph_info() {
                if let Some(Ok(ics)) = gi.math_italics_correction_info() {
                    if let Some(gid) = eff_gid {
                        if let Some(v) = ics.correction(GlyphId::from(gid)) {
                            return (v as f32 / upem) * em_px;
                        }
                    }
                    if let Some(gid) = base_gid {
                        if let Some(v) = ics.correction(GlyphId::from(gid)) {
                            return (v as f32 / upem) * em_px;
                        }
                    }
                }
            }
        }
        0.0
    }

    /// Retrieve the horizontal top accent attachment position (in pixels from left of glyph origin)
    /// for `ch` under `style` at `em_px`.
    pub fn top_accent_attachment(&self, style: MathStyle, ch: char, em_px: f32) -> Option<f32> {
        let gid = self.glyph_id_for_math(style, ch)?;
        let upem = Self::units_per_em(&self.math);
        let math = self.math.math().ok()?;
        let gi = math.math_glyph_info().ok()?;
        let tas = gi.math_top_accent_attachment()?.ok()?;
        let v = tas.attachment(GlyphId::from(gid))?;
        Some((v as f32 / upem) * em_px)
    }

    /// Calculate the horizontal math kerning adjustment between a base glyph and a script glyph.
    ///
    /// For superscript (`is_sub == false`), examines base's `top_right` kern and script's `bottom_left` kern.
    /// For subscript (`is_sub == true`), examines base's `bottom_right` kern and script's `top_left` kern.
    #[allow(clippy::too_many_arguments)]
    pub fn math_kern(
        &self,
        base_style: MathStyle,
        base_ch: char,
        script_style: MathStyle,
        script_ch: char,
        is_sub: bool,
        script_y: f32,
        em_px: f32,
    ) -> f32 {
        self.math_kern_styled(
            base_style,
            base_ch,
            script_style,
            script_ch,
            is_sub,
            script_y,
            em_px,
            0,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn math_kern_styled(
        &self,
        base_style: MathStyle,
        base_ch: char,
        script_style: MathStyle,
        script_ch: char,
        is_sub: bool,
        script_y: f32,
        em_px: f32,
        ssty: u8,
    ) -> f32 {
        let upem = Self::units_per_em(&self.math);
        let mut total_kern_units: i32 = 0;

        let eval_kern = |kern: &MathKern<'_>, height: i16| -> i16 {
            let heights = kern.correction_height();
            let values = kern.kern_values();
            for (idx, header) in heights.iter().enumerate() {
                if height <= header.value().to_i16() {
                    return values.get(idx).map_or(0, |k| k.value().to_i16());
                }
            }
            values.get(heights.len()).map_or(0, |k| k.value().to_i16())
        };

        let b_gid_opt = self.glyph_id_for_math(base_style, base_ch);
        let s_gid_opt = self
            .glyph_id_for_math_styled(script_style, script_ch, ssty)
            .or_else(|| self.glyph_id_for_math(script_style, script_ch));
        if let (Some(b_gid), Some(s_gid)) = (b_gid_opt, s_gid_opt) {
            if let Ok(math) = self.math.math() {
                if let Ok(gi) = math.math_glyph_info() {
                    if let Some(Ok(kern_info)) = gi.math_kern_info() {
                        let h_units = (-(script_y / em_px) * upem).round() as i16;

                        let b_corner = if is_sub {
                            MathKernCorner::BottomRight
                        } else {
                            MathKernCorner::TopRight
                        };
                        if let Some(k) = kern_info.kern(GlyphId::from(b_gid), b_corner) {
                            total_kern_units += eval_kern(&k, h_units) as i32;
                        }

                        let s_corner = if is_sub {
                            MathKernCorner::TopLeft
                        } else {
                            MathKernCorner::BottomLeft
                        };
                        if let Some(k) = kern_info.kern(GlyphId::from(s_gid), s_corner) {
                            total_kern_units += eval_kern(&k, h_units) as i32;
                        }
                    }
                }
            }
        }

        (total_kern_units as f32 / upem) * em_px
    }

    pub(super) fn pick(&self, style: MathStyle, ch: char) -> (&FontRef<'static>, GlyphId) {
        self.pick_styled(style, ch, 0)
    }

    pub(super) fn pick_styled(
        &self,
        style: MathStyle,
        ch: char,
        ssty: u8,
    ) -> (&FontRef<'static>, GlyphId) {
        if ssty > 0 && style != MathStyle::VectorMatrix {
            if let Some(base_gid) = self.glyph_id_for_math(style, ch) {
                let alt_gid = self.ssty_glyph(base_gid, ssty);
                if alt_gid != base_gid {
                    return (&self.math, GlyphId::from(alt_gid));
                }
            }
        }

        selection::pick_glyph(
            style,
            ch,
            &self.regular,
            &self.italic,
            &self.bold,
            &self.math,
        )
    }

    pub(super) fn glyph_bbox(font: &FontRef<'static>, id: GlyphId) -> Option<(i16, i16, i16, i16)> {
        if let (Ok(loca), Ok(glyf)) = (font.loca(None), font.glyf()) {
            let glyph = loca.get_glyf(id, &glyf).ok()??;
            let bbox = (glyph.x_min(), glyph.y_min(), glyph.x_max(), glyph.y_max());
            return (bbox.0 < bbox.2 && bbox.1 < bbox.3).then_some(bbox);
        }
        let bbox = GlyphMetrics::new(font, Size::unscaled(), LocationRef::default()).bounds(id)?;
        let res = (
            bbox.x_min.round() as i16,
            bbox.y_min.round() as i16,
            bbox.x_max.round() as i16,
            bbox.y_max.round() as i16,
        );
        (res.0 < res.2 && res.1 < res.3).then_some(res)
    }

    pub(super) fn glyph_px_bounds(
        font: &FontRef<'static>,
        id: GlyphId,
        em_px: f32,
        x: f32,
        y: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        let (x_min, y_min, x_max, y_max) = Self::glyph_bbox(font, id)?;
        let scale = em_px / Self::units_per_em(font);
        let (x_trunc, x_fract) = (x.trunc(), x.fract());
        let (y_trunc, y_fract) = (y.trunc(), y.fract());
        Some((
            (x_min as f32 * scale + x_fract).floor() + x_trunc,
            (y_max as f32 * -scale + y_fract).floor() + y_trunc,
            (x_max as f32 * scale + x_fract).ceil() + x_trunc,
            (y_min as f32 * -scale + y_fract).ceil() + y_trunc,
        ))
    }
}
