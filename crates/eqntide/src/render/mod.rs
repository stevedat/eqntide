//! Draws a MathML tree into raster alpha masks, PNG previews, EMF metafiles, and SVG.
//!
//! Word and WPS show an embedded OLE object through a cached *picture*; without
//! one the object is an empty frame. This module drives a TeX-style box layout
//! engine over embedded STIX Two fonts, following MathType's style conventions:
//!
//! ```text
//! MathNode (&str/XML tree)
//!   └─► layout::layout_math(math, font_pt) -> (LBox, em_px)
//!         ├─► render_preview / rasterize       -> Canvas coverage -> PNG (`png`)
//!         ├─► render_alpha_{fit,at}            -> scaled `AlphaMask` (UI bitmaps)
//!         ├─► render_interactive[_alpha_scaled]-> `InteractivePreview` (`HitRegion` + mask)
//!         ├─► emf::render_emf[_with_mtef]      -> vector EMF (+ optional MTEF record)
//!         └─► svg::render_svg                  -> vector SVG
//! ```
//!
//! * `layout` – box layout, one module per MathType palette group
//! * [`font`]   – font loading and glyph metrics / drawing
//! * [`canvas`] – coverage canvas the glyphs are drawn onto
//! * [`emf`]    – the same picture as vector EMF (what Word/WPS prefer for OLE previews)
//! * [`png`]    – PNG encoder for the alpha mask
//! * [`svg`]    – vector SVG export

pub mod canvas;
pub mod emf;
pub mod font;
pub(crate) mod layout;
pub mod png;
pub mod svg;

use ab_glyph_rasterizer::{point, Rasterizer};

use crate::error::{Error, Result};
use crate::mathml::MathNode;
use canvas::Canvas;
use font::fonts;
use layout::{Item, LBox};

/// Pixels per typographic point in the generated image (288 dpi).
pub const PX_PER_PT: f32 = 8.0;
/// MathML attribute marking interactive empty placeholder leaf nodes during rendering.
pub const PLACEHOLDER_ATTR: &str = "data-eqntide-placeholder";

const MAX_PIXELS: usize = 6_000_000;
const MAX_WIDTH_PX: usize = 20_000;
pub(crate) const MIN_FONT_PT: f32 = 1.0;
pub(crate) const MAX_FONT_PT: f32 = 200.0;

/// A rendered equation picture and its size/baseline in points.
#[derive(Debug, Clone)]
pub struct Preview {
    /// PNG bytes (black on transparent).
    pub png: Vec<u8>,
    /// Image width in points.
    pub width_pt: f32,
    /// Image height in points.
    pub height_pt: f32,
    /// Distance from the baseline down to the bottom of the image, in points.
    pub depth_pt: f32,
}

/// Coverage alpha mask rasterized directly at an exact pixel budget.
#[derive(Debug, Clone)]
pub struct AlphaMask {
    /// Pixel width of the alpha buffer.
    pub width: u32,
    /// Pixel height of the alpha buffer.
    pub height: u32,
    /// Row-major 8-bit alpha coverage values.
    pub alpha: Vec<u8>,
}

/// Region in typographic points, relative to the preview image's top-left.
#[derive(Clone, Debug)]
pub struct HitRegion {
    /// Candidate token caret positions on the image x axis, in points.
    pub carets: Vec<f32>,
    /// Child-index path from the `<math>` root to the target [`MathNode`].
    pub path: Vec<usize>,
    /// Left edge in points relative to the preview image.
    pub x: f32,
    /// Top edge in points relative to the preview image.
    pub y: f32,
    /// Bounding box width in points.
    pub width: f32,
    /// Bounding box height in points.
    pub height: f32,
    /// Baseline y coordinate in points from the top of the preview image.
    pub baseline: f32,
}

/// Combined rendered equation preview and structural hit-testing geometry.
#[derive(Clone, Debug)]
pub struct InteractivePreview {
    /// Rendered PNG image and point dimensions.
    pub preview: Preview,
    /// Ordered interactive hit regions for AST nodes in the equation.
    pub regions: Vec<HitRegion>,
}

/// Size of the picture [`render_preview`] would produce, in points:
/// `(width, ascent, descent)` of the equation box (without padding).
pub fn measure(math: &MathNode, font_pt: f32) -> Result<(f32, f32, f32)> {
    let (layout_box, _) = layout::layout_math(math, font_pt)?;
    Ok((
        layout_box.w / PX_PER_PT,
        layout_box.asc / PX_PER_PT,
        layout_box.desc / PX_PER_PT,
    ))
}

/// Draw `math` (a `<math>` tree) at `font_pt` points per em.
pub fn render_preview(math: &MathNode, font_pt: f32) -> Result<Preview> {
    let (layout_box, em) = layout::layout_math(math, font_pt)?;
    rasterize(&layout_box, em)
}

/// Lay out `math` at standard proportions and scale its vector geometry directly
/// to fit `(max_w_px, max_h_px)` in exact device pixels (1 texel = 1 pixel).
pub fn render_alpha_fit(math: &MathNode, max_w_px: f32, max_h_px: f32) -> Result<AlphaMask> {
    render_alpha_scaled(math, None, max_w_px, max_h_px)
}

/// Lay out `math` at `target_em_px` pixels per em, scaling down only when its
/// bounds exceed `(max_w_px, max_h_px)`.
pub fn render_alpha_at(
    math: &MathNode,
    target_em_px: f32,
    max_w_px: f32,
    max_h_px: f32,
) -> Result<AlphaMask> {
    render_alpha_scaled(math, Some(target_em_px), max_w_px, max_h_px)
}

/// Raster and hit geometry are generated from the same layout, returning the raw alpha mask
/// directly without PNG Zlib compression overhead. `raster_scale` scales output pixel dimensions
/// (1.0 = full `PX_PER_PT` 576 DPI; smaller or larger values match target display pixels)
/// while keeping `Preview` point dimensions and `HitRegion` coordinates in standard points.
pub fn render_interactive_alpha_scaled(
    math: &MathNode,
    font_pt: f32,
    raster_scale: f32,
) -> Result<(AlphaMask, InteractivePreview)> {
    render_interactive_alpha_inner(math, font_pt, raster_scale, None)
}

/// Variant of [`render_interactive_alpha_scaled`] that also clamps `raster_scale` so the
/// resulting alpha mask never exceeds `max_side_px` on either axis or `MAX_PIXELS` overall.
pub fn render_interactive_alpha_bounded(
    math: &MathNode,
    font_pt: f32,
    raster_scale: f32,
    max_side_px: u32,
) -> Result<(AlphaMask, InteractivePreview)> {
    render_interactive_alpha_inner(math, font_pt, raster_scale, Some(max_side_px))
}

fn render_interactive_alpha_inner(
    math: &MathNode,
    font_pt: f32,
    raster_scale: f32,
    max_side_px: Option<u32>,
) -> Result<(AlphaMask, InteractivePreview)> {
    let (mut layout_box, em) = layout::layout_math(math, font_pt)?;
    let font_set = fonts();
    let (min_x, max_x, min_y, max_y) = layout_box.ink_bounds(font_set);
    let asc = (-min_y).max(0.70 * em);
    let desc = max_y.max(0.22 * em);
    let left_extra = (-min_x).max(0.0);
    let right_extra = (max_x - layout_box.w).max(0.0);
    let (pad_x, pad_y) = (2.0f32, 2.0f32);
    let full_w_px = (layout_box.w + left_extra + right_extra + 2.0 * pad_x)
        .ceil()
        .max(1.0);
    let full_h_px = (asc + desc + 2.0 * pad_y).ceil().max(1.0);
    let origin_x = pad_x + left_extra;
    let origin_y = pad_y + asc;

    let mut paths = std::collections::HashMap::new();
    collect_node_paths(math, &mut vec![], &mut paths);

    let mut regions: Vec<HitRegion> = vec![];
    for hit in &layout_box.hits {
        let Some(path) = paths.get(&hit.key) else {
            continue;
        };
        let x = (origin_x + hit.x) / PX_PER_PT;
        let y = (origin_y + hit.y - hit.asc) / PX_PER_PT;
        let right = x + hit.w / PX_PER_PT;
        let bottom = y + (hit.asc + hit.desc) / PX_PER_PT;
        if let Some(region) = regions.iter_mut().find(|existing| &existing.path == path) {
            let max_right = (region.x + region.width).max(right);
            let max_bottom = (region.y + region.height).max(bottom);
            region.x = region.x.min(x);
            region.y = region.y.min(y);
            region.width = max_right - region.x;
            region.height = max_bottom - region.y;
            region.carets.extend(
                hit.carets
                    .iter()
                    .map(|caret| (origin_x + hit.x + caret) / PX_PER_PT),
            );
        } else {
            regions.push(HitRegion {
                carets: hit
                    .carets
                    .iter()
                    .map(|caret| (origin_x + hit.x + caret) / PX_PER_PT)
                    .collect(),
                path: path.clone(),
                x,
                y,
                width: right - x,
                height: bottom - y,
                baseline: (origin_y + hit.y) / PX_PER_PT,
            });
        }
    }
    regions.push(HitRegion {
        carets: vec![],
        path: vec![],
        x: origin_x / PX_PER_PT,
        y: (origin_y - layout_box.asc) / PX_PER_PT,
        width: layout_box.w / PX_PER_PT,
        height: (layout_box.asc + layout_box.desc) / PX_PER_PT,
        baseline: origin_y / PX_PER_PT,
    });
    for region in &mut regions {
        let is_text_positions = region
            .path
            .iter()
            .try_fold(math, |node, &index| node.children.get(index))
            .is_some_and(|node| {
                node.tag == "mtext" && region.carets.len() == node.text.chars().count() + 1
            });
        // Text offsets index the original characters, including zero-width combining marks.
        if !is_text_positions {
            region.carets.sort_by(f32::total_cmp);
            region
                .carets
                .dedup_by(|left, right| (*left - *right).abs() < 0.001);
        }
    }

    let requested_scale = if raster_scale.is_finite() {
        raster_scale.clamp(0.25, 4.0)
    } else {
        1.0
    };
    let scale = if requested_scale > 1.0 || max_side_px.is_some() {
        let side_limit = max_side_px
            .map_or(MAX_WIDTH_PX, |limit| (limit as usize).min(MAX_WIDTH_PX))
            .max(1) as f32;
        let usable_side = (side_limit - 2.0).max(1.0);
        let max_w_scale = usable_side / full_w_px.max(1.0);
        let max_h_scale = usable_side / full_h_px.max(1.0);
        let max_area_scale =
            ((MAX_PIXELS as f32 - 1.0) / (full_w_px * full_h_px).max(1.0)).sqrt() * 0.99;
        let max_fit = max_w_scale.min(max_h_scale).min(max_area_scale);
        if max_side_px.is_some() {
            requested_scale.min(max_fit).max(f32::MIN_POSITIVE)
        } else {
            requested_scale.min(max_fit).max(0.25)
        }
    } else {
        requested_scale
    };
    let (w_px, h_px, alpha) = if (scale - 1.0).abs() > 1e-4 {
        scale_layout_box(&mut layout_box, scale);
        rasterize_alpha(
            &layout_box,
            pad_x * scale,
            pad_y * scale,
            left_extra * scale,
            right_extra * scale,
            asc * scale,
            desc * scale,
        )?
    } else {
        rasterize_alpha(
            &layout_box,
            pad_x,
            pad_y,
            left_extra,
            right_extra,
            asc,
            desc,
        )?
    };

    let preview = Preview {
        png: Vec::new(),
        width_pt: full_w_px / PX_PER_PT,
        height_pt: full_h_px / PX_PER_PT,
        depth_pt: (desc + pad_y) / PX_PER_PT,
    };
    Ok((
        AlphaMask {
            width: w_px as u32,
            height: h_px as u32,
            alpha,
        },
        InteractivePreview { preview, regions },
    ))
}

/// Raster and hit geometry are generated from exactly the same layout.
/// Metadata is separate from drawing primitives and cannot change EMF/PNG output.
pub fn render_interactive(math: &MathNode, font_pt: f32) -> Result<InteractivePreview> {
    let (mask, mut interactive) = render_interactive_alpha_scaled(math, font_pt, 1.0)?;
    let ppm = (PX_PER_PT * 72.0 / 0.0254).round() as u32;
    interactive.preview.png = png::encode_alpha(mask.width, mask.height, &mask.alpha, ppm);
    Ok(interactive)
}

/// Validate that `font_pt` is finite and within `[MIN_FONT_PT, MAX_FONT_PT]`.
pub(crate) fn validate_font_pt(font_pt: f32) -> Result<f32> {
    if font_pt.is_finite() && (MIN_FONT_PT..=MAX_FONT_PT).contains(&font_pt) {
        Ok(font_pt)
    } else {
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("font_pt must be finite and between {MIN_FONT_PT} and {MAX_FONT_PT}"),
        )))
    }
}

fn render_alpha_scaled(
    math: &MathNode,
    target_em_px: Option<f32>,
    max_w_px: f32,
    max_h_px: f32,
) -> Result<AlphaMask> {
    if !max_w_px.is_finite() || !max_h_px.is_finite() || max_w_px <= 0.0 || max_h_px <= 0.0 {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "max_w_px and max_h_px must be finite positive numbers",
        )));
    }
    let (mut layout_box, em) = layout::layout_math(math, 12.0)?;
    let font_set = fonts();
    let (min_x, max_x, min_y, max_y) = layout_box.ink_bounds(font_set);
    let asc = (-min_y).max(0.70 * em);
    let desc = max_y.max(0.22 * em);
    let left_extra = (-min_x).max(0.0);
    let right_extra = (max_x - layout_box.w).max(0.0);
    let box_w = (layout_box.w + left_extra + right_extra).max(1.0);
    let box_h = (asc + desc).max(1.0);
    let pad = 1.0f32;
    let avail_w = (max_w_px - 2.0 * pad - 0.01).max(1.0);
    let avail_h = (max_h_px - 2.0 * pad - 0.01).max(1.0);
    let fit_scale = (avail_w / box_w).min(avail_h / box_h);
    let scale = match target_em_px {
        Some(target) if target.is_finite() && target > 0.0 => fit_scale.min(target / em),
        _ => fit_scale,
    };

    scale_layout_box(&mut layout_box, scale);

    let (w_px, h_px, alpha) = rasterize_alpha_ss(
        &layout_box,
        pad,
        pad,
        left_extra * scale,
        right_extra * scale,
        asc * scale,
        desc * scale,
        4,
    )?;
    Ok(AlphaMask {
        width: w_px as u32,
        height: h_px as u32,
        alpha,
    })
}

fn scale_layout_box(layout_box: &mut LBox, scale: f32) {
    layout_box.w *= scale;
    layout_box.asc *= scale;
    layout_box.desc *= scale;
    for item in &mut layout_box.items {
        match item {
            Item::Glyph { em, x, y, .. } => {
                *em *= scale;
                *x *= scale;
                *y *= scale;
            }
            Item::Poly(points) => {
                for (x, y) in points {
                    *x *= scale;
                    *y *= scale;
                }
            }
            Item::Contours(contours) => {
                for points in contours {
                    for (x, y) in points {
                        *x *= scale;
                        *y *= scale;
                    }
                }
            }
        }
    }
}

fn collect_node_paths(
    node: &MathNode,
    path: &mut Vec<usize>,
    paths: &mut std::collections::HashMap<usize, Vec<usize>>,
) {
    paths.insert(node as *const _ as usize, path.clone());
    for (i, child) in node.children.iter().enumerate() {
        path.push(i);
        collect_node_paths(child, path, paths);
        path.pop();
    }
}

fn rasterize(layout_box: &LBox, em: f32) -> Result<Preview> {
    let font_set = fonts();
    let (min_x, max_x, min_y, max_y) = layout_box.ink_bounds(font_set);
    let asc = (-min_y).max(0.70 * em);
    let desc = max_y.max(0.22 * em);
    let left_extra = (-min_x).max(0.0);
    let right_extra = (max_x - layout_box.w).max(0.0);
    let (pad_x, pad_y) = (2.0f32, 2.0f32);
    let (w_px, h_px, alpha) =
        rasterize_alpha(layout_box, pad_x, pad_y, left_extra, right_extra, asc, desc)?;
    let ppm = (PX_PER_PT * 72.0 / 0.0254).round() as u32;
    Ok(Preview {
        png: png::encode_alpha(w_px as u32, h_px as u32, &alpha, ppm),
        width_pt: w_px as f32 / PX_PER_PT,
        height_pt: h_px as f32 / PX_PER_PT,
        depth_pt: (desc + pad_y) / PX_PER_PT,
    })
}

fn rasterize_alpha(
    layout_box: &LBox,
    pad_x: f32,
    pad_y: f32,
    left_extra: f32,
    right_extra: f32,
    asc: f32,
    desc: f32,
) -> Result<(usize, usize, Vec<u8>)> {
    rasterize_alpha_ss(
        layout_box,
        pad_x,
        pad_y,
        left_extra,
        right_extra,
        asc,
        desc,
        2,
    )
}

#[allow(clippy::too_many_arguments)]
fn rasterize_alpha_ss(
    layout_box: &LBox,
    pad_x: f32,
    pad_y: f32,
    left_extra: f32,
    right_extra: f32,
    asc: f32,
    desc: f32,
    requested_ss: usize,
) -> Result<(usize, usize, Vec<u8>)> {
    let out_w = (layout_box.w + left_extra + right_extra + 2.0 * pad_x)
        .ceil()
        .max(1.0) as usize;
    let out_h = (asc + desc + 2.0 * pad_y).ceil().max(1.0) as usize;
    if out_w > MAX_WIDTH_PX || out_h > MAX_WIDTH_PX || out_w.saturating_mul(out_h) > MAX_PIXELS {
        return Err(Error::PreviewTooLarge {
            width: out_w,
            height: out_h,
        });
    }

    let ss = [requested_ss.max(1), 2, 1]
        .into_iter()
        .find(|&candidate| {
            let ss_w = out_w.saturating_mul(candidate);
            let ss_h = out_h.saturating_mul(candidate);
            ss_w <= MAX_WIDTH_PX && ss_w.saturating_mul(ss_h) <= MAX_PIXELS
        })
        .unwrap_or(1);

    let ss_f = ss as f32;
    let w_px = out_w * ss;
    let h_px = out_h * ss;
    let (origin_x, origin_y) = ((pad_x + left_extra) * ss_f, (pad_y + asc) * ss_f);
    let mut canvas = if ss >= 2 {
        Canvas::new_union(w_px, h_px)
    } else {
        Canvas::new(w_px, h_px)
    };
    draw_items_to_canvas(
        &layout_box.items,
        origin_x,
        origin_y,
        ss_f,
        ss >= 2,
        &mut canvas,
    );

    let alpha: Vec<u8> = if ss == 1 {
        canvas
            .cov
            .iter()
            .map(|cov| (cov * 255.0 + 0.5) as u8)
            .collect()
    } else {
        let inv_area = 1.0 / (ss * ss) as f32;
        let mut downsampled = Vec::with_capacity(out_w * out_h);
        for out_y in 0..out_h {
            let base_y = out_y * ss;
            for out_x in 0..out_w {
                let base_x = out_x * ss;
                let mut sum = 0.0f32;
                for sub_y in 0..ss {
                    let row_start = (base_y + sub_y) * w_px + base_x;
                    for sub_x in 0..ss {
                        sum += canvas.cov[row_start + sub_x];
                    }
                }
                downsampled.push((sum * inv_area * 255.0 + 0.5).min(255.0) as u8);
            }
        }
        downsampled
    };
    Ok((out_w, out_h, alpha))
}

fn draw_items_to_canvas(
    items: &[Item],
    origin_x: f32,
    origin_y: f32,
    scale: f32,
    isolate_polys: bool,
    canvas: &mut Canvas,
) {
    let font_set = fonts();
    let w_px = canvas.w;
    let h_px = canvas.h;
    let mut rasterizer: Option<Rasterizer> = None;

    for item in items {
        match item {
            Item::Glyph {
                ch,
                face,
                em,
                x,
                y,
                ssty,
            } => font_set.draw_styled(
                *face,
                *ch,
                *em * scale,
                origin_x + x * scale,
                origin_y + y * scale,
                canvas,
                *ssty,
            ),
            Item::Poly(points) => {
                if points.len() < 3 {
                    continue;
                }
                let mut shifted: Vec<(f32, f32)> = points
                    .iter()
                    .map(|(px, py)| (origin_x + px * scale, origin_y + py * scale))
                    .collect();
                if signed_area(&shifted) < 0.0 {
                    shifted.reverse();
                }
                if isolate_polys {
                    rasterize_contours_into_canvas(&[shifted], w_px, h_px, canvas);
                } else {
                    let target_ras = rasterizer.get_or_insert_with(|| Rasterizer::new(w_px, h_px));
                    for idx in 0..shifted.len() {
                        let (start, end) = (shifted[idx], shifted[(idx + 1) % shifted.len()]);
                        target_ras.draw_line(point(start.0, start.1), point(end.0, end.1));
                    }
                }
            }
            Item::Contours(contours) => {
                let mut shifted: Vec<Vec<(f32, f32)>> = contours
                    .iter()
                    .filter(|points| points.len() >= 3)
                    .map(|points| {
                        points
                            .iter()
                            .map(|(px, py)| (origin_x + px * scale, origin_y + py * scale))
                            .collect()
                    })
                    .collect();
                if shifted.is_empty() {
                    continue;
                }
                // Orient by the largest-magnitude contour so inner holes keep
                // their opposite winding and subtract cleanly instead of filling.
                let outer_area = shifted
                    .iter()
                    .map(|poly| signed_area(poly))
                    .max_by(|left, right| left.abs().total_cmp(&right.abs()))
                    .unwrap_or(0.0);
                if outer_area < 0.0 {
                    for poly in &mut shifted {
                        poly.reverse();
                    }
                }
                rasterize_contours_into_canvas(&shifted, w_px, h_px, canvas);
            }
        }
    }
    if let Some(target_ras) = rasterizer {
        target_ras.for_each_pixel(|idx, alpha_val| {
            let px = (idx % w_px) as i64;
            let py = (idx / w_px) as i64;
            canvas.add(px, py, alpha_val);
        });
    }
}

fn rasterize_contours_into_canvas(
    contours: &[Vec<(f32, f32)>],
    w_px: usize,
    h_px: usize,
    canvas: &mut Canvas,
) {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for poly in contours {
        for &(px, py) in poly {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
            min_y = min_y.min(py);
            max_y = max_y.max(py);
        }
    }
    let bx0 = (min_x.floor().max(0.0) as usize).min(w_px);
    let by0 = (min_y.floor().max(0.0) as usize).min(h_px);
    let bx1 = (max_x.ceil().max(0.0) as usize).min(w_px);
    let by1 = (max_y.ceil().max(0.0) as usize).min(h_px);
    if bx1 <= bx0 || by1 <= by0 {
        return;
    }
    let box_w = bx1 - bx0;
    let box_h = by1 - by0;
    let (fx0, fy0) = (bx0 as f32, by0 as f32);
    let mut sub_ras = Rasterizer::new(box_w, box_h);
    for poly in contours {
        for idx in 0..poly.len() {
            let (start, end) = (poly[idx], poly[(idx + 1) % poly.len()]);
            sub_ras.draw_line(
                point(start.0 - fx0, start.1 - fy0),
                point(end.0 - fx0, end.1 - fy0),
            );
        }
    }
    sub_ras.for_each_pixel(|idx, alpha_val| {
        let local_x = idx % box_w;
        let local_y = idx / box_w;
        canvas.add((bx0 + local_x) as i64, (by0 + local_y) as i64, alpha_val);
    });
}

fn signed_area(points: &[(f32, f32)]) -> f32 {
    (0..points.len())
        .map(|i| {
            let (curr, next) = (points[i], points[(i + 1) % points.len()]);
            curr.0 * next.1 - next.0 * curr.1
        })
        .sum()
}

#[cfg(test)]
mod interactive_tests {
    use super::*;
    use std::io::Read;

    fn decode_indexed_alpha_png(png: &[u8]) -> (usize, usize, Vec<u8>) {
        let mut pos = 8usize;
        let mut width = 0usize;
        let mut height = 0usize;
        let mut idat = Vec::new();
        while pos + 12 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &png[pos + 4..pos + 8];
            let data = &png[pos + 8..pos + 8 + len];
            if kind == b"IHDR" {
                width = u32::from_be_bytes(data[0..4].try_into().unwrap()) as usize;
                height = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
            } else if kind == b"IDAT" {
                idat.extend_from_slice(data);
            }
            pos += 12 + len;
        }
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&idat[..])
            .read_to_end(&mut raw)
            .unwrap();
        let stride = width + 1;
        let mut out = vec![0u8; width * height];
        for y in 0..height {
            let filter_type = raw[y * stride];
            let row = &raw[y * stride + 1..(y + 1) * stride];
            for x in 0..width {
                let left = if x > 0 { out[y * width + x - 1] } else { 0 };
                let up = if y > 0 { out[(y - 1) * width + x] } else { 0 };
                let upper_left = if x > 0 && y > 0 {
                    out[(y - 1) * width + x - 1]
                } else {
                    0
                };
                let val = match filter_type {
                    0 => row[x],
                    1 => row[x].wrapping_add(left),
                    2 => row[x].wrapping_add(up),
                    3 => row[x].wrapping_add((((left as u16) + (up as u16)) / 2) as u8),
                    4 => {
                        let pred = left as i32 + up as i32 - upper_left as i32;
                        let dist_left = (pred - left as i32).abs();
                        let dist_up = (pred - up as i32).abs();
                        let dist_ul = (pred - upper_left as i32).abs();
                        let paeth = if dist_left <= dist_up && dist_left <= dist_ul {
                            left
                        } else if dist_up <= dist_ul {
                            up
                        } else {
                            upper_left
                        };
                        row[x].wrapping_add(paeth)
                    }
                    _ => unreachable!(),
                };
                out[y * width + x] = val;
            }
        }
        (width, height, out)
    }

    #[test]
    fn fraction_hit_regions_share_the_raster_coordinate_system() {
        let math = MathNode::parse(
            "<math><mfrac><mi>a</mi><msup><mi>b</mi><mn>2</mn></msup></mfrac></math>",
        )
        .unwrap();
        let interactive = render_interactive(&math, 12.0).unwrap();
        assert_eq!(
            interactive.preview.png,
            render_preview(&math, 12.0).unwrap().png
        );
        let numerator = interactive
            .regions
            .iter()
            .find(|region| region.path == [0, 0])
            .unwrap();
        let denominator = interactive
            .regions
            .iter()
            .find(|region| region.path == [0, 1])
            .unwrap();
        assert!(numerator.baseline < denominator.baseline);
        for region in &interactive.regions {
            assert!(region.x.is_finite() && region.y.is_finite());
        }
    }

    #[test]
    fn proportional_text_has_glyph_based_caret_positions() {
        let math = MathNode::parse("<math><mtext>Wi</mtext></math>").unwrap();
        let preview = render_interactive(&math, 12.0).unwrap();
        let region = preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .unwrap();
        assert_eq!(region.carets.len(), 3);
        assert!(region.carets[1] - region.carets[0] > region.carets[2] - region.carets[1]);
    }

    #[test]
    fn text_caret_positions_include_spaces_and_combining_marks() {
        let math = MathNode::parse("<math><mtext>e\u{0302}\u{0301} x</mtext></math>").unwrap();
        let preview = render_interactive(&math, 12.0).unwrap();
        let region = preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .unwrap();
        assert_eq!(region.carets.len(), 6);
        assert!(region.carets[4] > region.carets[3]);
    }

    #[test]
    fn standalone_text_spaces_advance_layout_and_emf() {
        use font::Face;

        let empty = MathNode::new("math");
        let blank_emf = emf::render_emf(&empty, 12.0).unwrap();
        for ch in [' ', '\u{00A0}'] {
            let math =
                MathNode::with_children("math", vec![MathNode::leaf("mtext", &ch.to_string())]);
            let (layout_box, em) = layout::layout_math(&math, 12.0).unwrap();
            let advance = fonts().advance(Face::Text, ch, em);
            assert!(advance > 0.0);
            assert_eq!(layout_box.w, advance);
            assert!(emf::render_emf(&math, 12.0).unwrap().width_pt > blank_emf.width_pt);
        }
    }

    #[test]
    fn unit_with_trailing_space_uses_text_glyph_and_advance() {
        use font::Face;

        for (ch, space) in [('m', ' '), ('s', '\u{00A0}')] {
            let math = MathNode::with_children(
                "math",
                vec![MathNode::leaf("mtext", &format!("{ch}{space}"))],
            );
            let (layout_box, em) = layout::layout_math(&math, 12.0).unwrap();
            assert!(matches!(
                layout_box.items.first(),
                Some(Item::Glyph { ch: glyph, face: Face::Text, .. }) if *glyph == ch
            ));
            let expected =
                fonts().advance(Face::Text, ch, em) + fonts().advance(Face::Text, space, em);
            assert!((layout_box.w - expected).abs() < 0.0001);
        }
    }

    fn integral_regions(xml: &str) -> (HitRegion, HitRegion, HitRegion) {
        let preview = render_interactive(&MathNode::parse(xml).unwrap(), 12.0).unwrap();
        let find = |path: &[usize]| {
            preview
                .regions
                .iter()
                .find(|region| region.path == path)
                .unwrap()
                .clone()
        };
        (find(&[0, 0]), find(&[0, 1]), find(&[0, 2]))
    }

    #[test]
    fn integral_under_over_regions_are_above_and_below_the_operator() {
        let (base, lo, hi) = integral_regions(
            "<math><munderover><mo>∫</mo><mi>a</mi><mi>b</mi></munderover></math>",
        );
        assert!(hi.y + hi.height < base.y);
        assert!(lo.y > base.y + base.height);
        assert!(hi.x < base.x + base.width);
        assert!(lo.x < base.x + base.width);
    }

    #[test]
    fn integral_layout_honors_explicit_word_limit_placement() {
        let (base, lo, hi) = integral_regions(
            r#"<math><munderover data-limloc="subSup"><mo>∫</mo><mi>a</mi><mi>b</mi></munderover></math>"#,
        );
        assert!(lo.x > base.x + base.width - 0.5);
        assert!(hi.x > base.x + base.width - 0.5);
        let (base, lo, hi) = integral_regions(
            r#"<math><msubsup data-limloc="undOvr"><mo>∫</mo><mi>a</mi><mi>b</mi></msubsup></math>"#,
        );
        assert!(hi.y + hi.height < base.y);
        assert!(lo.y > base.y + base.height);
    }

    #[test]
    fn hollow_double_arrow_preserves_transparent_interior() {
        for (latex, band_end_ratio) in [
            (r"\overaccent{⇔}{x}", 0.45),
            (r"\overset{a}{\Leftrightarrow}", 1.0),
        ] {
            let math = crate::latex::parse_latex_to_mathml(latex).unwrap();
            let preview = render_preview(&math, 14.0).unwrap();
            let (width, height, alpha) = decode_indexed_alpha_png(&preview.png);
            let col = width / 2;
            let y_max = ((height as f32) * band_end_ratio) as usize;
            // Scan down the middle column of the arrow band: expect two ink peaks
            // (upper shaft and lower shaft) separated by transparent pixels (alpha == 0).
            let col_samples: Vec<u8> = (0..y_max).map(|y| alpha[y * width + col]).collect();
            let mut ink_runs = 0usize;
            let mut has_hollow_gap = false;
            let mut in_ink = false;
            let mut seen_first_run = false;
            for &alpha_val in &col_samples {
                if alpha_val >= 200 {
                    if !in_ink {
                        in_ink = true;
                        ink_runs += 1;
                    }
                } else {
                    if in_ink {
                        in_ink = false;
                        seen_first_run = true;
                    }
                    if seen_first_run && ink_runs == 1 && alpha_val == 0 {
                        has_hollow_gap = true;
                    }
                }
            }
            assert!(
                ink_runs >= 2 && has_hollow_gap,
                "{latex}: expected two horizontal shaft walls with a transparent hollow gap at x={col}, ys={col_samples:?}"
            );
        }
    }

    #[test]
    fn arrow_and_extender_share_vertical_axis() {
        let font_set = fonts();
        let axis_of = |ch: char| -> f32 {
            let polys = font_set.glyph_polys(font::Face::Symbol, ch, 100.0, 100.0, 0.0, 0.0);
            let (min_y, max_y) = polys
                .iter()
                .flatten()
                .fold((f32::MAX, f32::MIN), |(lo, hi), &(_, y)| {
                    (lo.min(y), hi.max(y))
                });
            -(min_y + max_y) / 2.0
        };
        let mid_arrow = axis_of('\u{2192}');
        let mid_ext = axis_of('\u{23AF}');
        assert!(
            (mid_arrow - mid_ext).abs() < 1.0 && (mid_arrow - 25.9).abs() < 1.0,
            "arrow axis ({mid_arrow}) and extender axis ({mid_ext}) should match (~25.9px at 100px em)"
        );
    }

    #[test]
    fn render_alpha_at_caps_short_symbols_without_upscaling() {
        let star = MathNode::with_children("math", vec![MathNode::leaf("mo", "★")]);
        let alpha = MathNode::with_children("math", vec![MathNode::leaf("mi", "α")]);
        let frac = crate::latex::parse_latex_to_mathml(r"\frac{x}{y}").unwrap();

        let fit_star = render_alpha_fit(&star, 54.0, 32.0).unwrap();
        let at_star = render_alpha_at(&star, 15.0, 54.0, 32.0).unwrap();
        let at_alpha = render_alpha_at(&alpha, 15.0, 54.0, 32.0).unwrap();
        let at_frac = render_alpha_at(&frac, 15.0, 54.0, 32.0).unwrap();

        assert!(at_star.height < fit_star.height);
        assert!(at_star.height <= 20 && at_alpha.height <= 20);
        assert!((at_star.height as i32 - at_alpha.height as i32).abs() <= 2);
        assert!(at_frac.width <= 54 && at_frac.height <= 32);
        assert!(at_star.alpha.iter().any(|&alpha_val| alpha_val > 0));
        assert!(at_alpha.alpha.iter().any(|&alpha_val| alpha_val > 0));
        assert!(at_frac.alpha.iter().any(|&alpha_val| alpha_val > 0));
    }

    #[test]
    fn palette_arrow_and_integral_shafts_have_uniform_coverage() {
        // Palette thumbnail for `\overset{□}{\rightarrow}`: column alpha sums across the
        // horizontal shaft must remain uniform instead of spiking 2x where pieces overlap.
        let arrow = crate::catalog::preview_template(r"\overset{#?}{\rightarrow}").unwrap();
        let mask = render_alpha_at(&arrow, 17.0, 40.0, 26.0).unwrap();
        let width = mask.width as usize;
        let height = mask.height as usize;
        // Shaft sits below the top placeholder box (lower ~40% of the icon).
        let shaft_y_start = (height * 58) / 100;
        let shaft_cols: Vec<u32> = (2..width.saturating_sub(6))
            .map(|col| {
                (shaft_y_start..height)
                    .map(|row| u32::from(mask.alpha[row * width + col]))
                    .sum::<u32>()
            })
            .filter(|&col_sum| col_sum > 0)
            .collect();
        let min_col = *shaft_cols.iter().min().unwrap();
        let max_col = *shaft_cols.iter().max().unwrap();
        assert!(
            max_col <= min_col + 25,
            "arrow shaft column coverage varies too wildly (min={min_col}, max={max_col}, cols={shaft_cols:?})"
        );

        // Palette thumbnail for `\int`: middle stem join must not produce a brighter knot.
        let integral = crate::catalog::preview_template(r"\int").unwrap();
        let int_mask = render_alpha_at(&integral, 17.0, 40.0, 26.0).unwrap();
        let int_w = int_mask.width as usize;
        let int_h = int_mask.height as usize;
        let stem_rows: Vec<u32> = (int_h / 3..(int_h * 2) / 3)
            .map(|row| {
                (0..int_w)
                    .map(|col| u32::from(int_mask.alpha[row * int_w + col]))
                    .sum::<u32>()
            })
            .collect();
        let min_row = *stem_rows.iter().min().unwrap();
        let max_row = *stem_rows.iter().max().unwrap();
        assert!(
            max_row <= min_row + 30,
            "integral stem middle coverage spiked at joint (min={min_row}, max={max_row}, rows={stem_rows:?})"
        );
    }

    #[test]
    fn root_region_y_aligns_with_tallest_child_relative_to_baseline() {
        let math = MathNode::with_children(
            "math",
            vec![
                MathNode::leaf("mi", "x"),
                MathNode::leaf("mo", "+"),
                MathNode::leaf("mn", "1"),
            ],
        );
        let preview = render_interactive(&math, 12.0).unwrap();
        let root = preview
            .regions
            .iter()
            .find(|region| region.path.is_empty())
            .unwrap();
        let plus = preview
            .regions
            .iter()
            .find(|region| region.path == [1])
            .unwrap();
        let num = preview
            .regions
            .iter()
            .find(|region| region.path == [2])
            .unwrap();
        assert!(
            (root.y - num.y).abs() < 0.05,
            "root y ({}) must align with tallest child top ({})",
            root.y,
            num.y
        );
        assert!(
            ((root.y + root.height) - (plus.y + plus.height)).abs() < 0.05,
            "root bottom ({}) must align with lowest child bottom ({})",
            root.y + root.height,
            plus.y + plus.height
        );
    }

    #[test]
    fn unwrapped_top_level_mrow_emits_main_baseline_hit_region() {
        let math = MathNode::parse("<math><mrow><mfrac><mn>1</mn><mn>2</mn></mfrac></mrow></math>")
            .unwrap();
        let preview = render_interactive(&math, 12.0).unwrap();
        let root = preview
            .regions
            .iter()
            .find(|region| region.path.is_empty())
            .expect("missing root HitRegion");
        let top_mrow = preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .expect("missing unwrapped top-level <mrow> HitRegion at path [0]");
        let numerator = preview
            .regions
            .iter()
            .find(|region| region.path == [0, 0, 0])
            .expect("missing numerator HitRegion");
        let denominator = preview
            .regions
            .iter()
            .find(|region| region.path == [0, 0, 1])
            .expect("missing denominator HitRegion");

        assert!(
            (top_mrow.baseline - root.baseline).abs() < 0.05,
            "top-level <mrow> baseline ({}) must match main equation baseline ({}), not numerator ({})",
            top_mrow.baseline,
            root.baseline,
            numerator.baseline
        );
        assert!(
            numerator.baseline < top_mrow.baseline && top_mrow.baseline < denominator.baseline,
            "expected numerator ({}) < main baseline ({}) < denominator ({})",
            numerator.baseline,
            top_mrow.baseline,
            denominator.baseline
        );
        assert!(top_mrow.width > 0.0 && top_mrow.height > 0.0);

        let empty_wrapped = MathNode::parse("<math><mrow/></math>").unwrap();
        let empty_preview = render_interactive(&empty_wrapped, 12.0).unwrap();
        let empty_root = empty_preview
            .regions
            .iter()
            .find(|region| region.path.is_empty())
            .unwrap();
        let empty_mrow = empty_preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .expect("missing empty unwrapped <mrow> HitRegion at path [0]");
        assert!((empty_mrow.baseline - empty_root.baseline).abs() < 0.05);
    }

    #[test]
    fn evaluation_bar_base_and_limits_have_distinct_hit_regions() {
        // 1. Trailing evaluation bar: `x|_{0}^{1}`
        let trailing = MathNode::parse(
            "<math><mi>x</mi><msubsup><mo>|</mo><mn>0</mn><mn>1</mn></msubsup></math>",
        )
        .unwrap();
        let trailing_preview = render_interactive(&trailing, 12.0).unwrap();
        let trailing_root = trailing_preview
            .regions
            .iter()
            .find(|region| region.path.is_empty())
            .unwrap();
        let base_x = trailing_preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .expect("missing base x HitRegion");
        let eval_struct = trailing_preview
            .regions
            .iter()
            .find(|region| region.path == [1])
            .expect("missing msubsup HitRegion");
        let bar = trailing_preview
            .regions
            .iter()
            .find(|region| region.path == [1, 0])
            .expect("missing evaluation bar <mo> HitRegion");
        let lower = trailing_preview
            .regions
            .iter()
            .find(|region| region.path == [1, 1])
            .expect("missing lower limit HitRegion");
        let upper = trailing_preview
            .regions
            .iter()
            .find(|region| region.path == [1, 2])
            .expect("missing upper limit HitRegion");

        assert!((bar.baseline - trailing_root.baseline).abs() < 0.05);
        assert!(bar.x >= base_x.x + base_x.width - 0.1);
        assert!(
            bar.x + bar.width <= lower.x + 0.05 && bar.x + bar.width <= upper.x + 0.05,
            "bar right edge ({}) must not swallow limit starts (lower={}, upper={})",
            bar.x + bar.width,
            lower.x,
            upper.x
        );
        assert!(bar.width < eval_struct.width);
        assert!(upper.baseline < bar.baseline && bar.baseline < lower.baseline);

        // 2. Fenced evaluation-bar base row: `\left. x \right|_{0}^{1}`
        let fenced = MathNode::parse(
            r#"<math><msubsup><mrow><mo form="prefix" stretchy="true"></mo><mi>x</mi><mo form="postfix" stretchy="true">|</mo></mrow><mn>0</mn><mn>1</mn></msubsup></math>"#,
        )
        .unwrap();
        let fenced_preview = render_interactive(&fenced, 12.0).unwrap();
        let fenced_root = fenced_preview
            .regions
            .iter()
            .find(|region| region.path.is_empty())
            .unwrap();
        let base_row = fenced_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 0])
            .expect("missing fenced eval-bar base <mrow> HitRegion");
        let inner_x = fenced_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 0, 1])
            .expect("missing inner x HitRegion");
        let fenced_bar = fenced_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 0, 2])
            .expect("missing fenced eval-bar <mo> HitRegion");
        let fenced_lower = fenced_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 1])
            .expect("missing fenced lower limit HitRegion");
        let fenced_upper = fenced_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 2])
            .expect("missing fenced upper limit HitRegion");

        assert!(
            (base_row.baseline - fenced_root.baseline).abs() < 0.05,
            "fenced eval-bar base <mrow> baseline ({}) must match main baseline ({})",
            base_row.baseline,
            fenced_root.baseline
        );
        assert!(
            base_row.x + base_row.width <= fenced_lower.x + 0.05
                && base_row.x + base_row.width <= fenced_upper.x + 0.05,
            "base <mrow> right edge ({}) must not swallow limits (lower={}, upper={})",
            base_row.x + base_row.width,
            fenced_lower.x,
            fenced_upper.x
        );
        assert!(
            fenced_bar.x >= inner_x.x + inner_x.width - 0.1
                && fenced_bar.x + fenced_bar.width <= fenced_lower.x + 0.05
                && fenced_bar.x + fenced_bar.width <= fenced_upper.x + 0.05,
            "fenced bar [{}, {}] must sit strictly between inner_x right ({}) and limits ({}, {})",
            fenced_bar.x,
            fenced_bar.x + fenced_bar.width,
            inner_x.x + inner_x.width,
            fenced_lower.x,
            fenced_upper.x
        );
        assert!(
            fenced_upper.baseline < base_row.baseline && base_row.baseline < fenced_lower.baseline
        );
    }

    #[test]
    fn whitespace_only_mtext_has_line_height_and_caret_positions() {
        for (text, expected_chars) in [
            ("\u{2009}", 1usize),
            ("  ", 2usize),
            ("\u{00A0}\u{2009}", 2usize),
        ] {
            let math = MathNode::with_children("math", vec![MathNode::leaf("mtext", text)]);
            let preview = render_interactive(&math, 12.0).unwrap();
            let region = preview
                .regions
                .iter()
                .find(|entry| entry.path == [0])
                .unwrap_or_else(|| panic!("missing HitRegion for whitespace mtext {text:?}"));

            assert!(
                region.width > 0.0,
                "whitespace mtext {text:?} must have positive width"
            );
            assert!(
                region.height > 0.0,
                "whitespace mtext {text:?} must have non-zero line height"
            );
            assert!(
                region.y < region.baseline && region.y + region.height > region.baseline,
                "whitespace mtext {text:?} box [{}, {}] must span baseline {}",
                region.y,
                region.y + region.height,
                region.baseline
            );
            assert_eq!(
                region.carets.len(),
                expected_chars + 1,
                "whitespace mtext {text:?} must emit char_count + 1 caret stops"
            );
            assert!((region.carets[0] - region.x).abs() < 0.01);
            assert!((*region.carets.last().unwrap() - (region.x + region.width)).abs() < 0.01);
            for window in region.carets.windows(2) {
                assert!(
                    window[1] > window[0],
                    "whitespace mtext {text:?} carets must strictly increase: {:?}",
                    region.carets
                );
            }
        }

        // Also verify whitespace-only `<mtext>` laid out directly inside a structural slot.
        let in_frac = MathNode::with_children(
            "math",
            vec![MathNode::with_children(
                "mfrac",
                vec![
                    MathNode::leaf("mtext", "\u{2009}"),
                    MathNode::leaf("mn", "2"),
                ],
            )],
        );
        let frac_preview = render_interactive(&in_frac, 12.0).unwrap();
        let num_region = frac_preview
            .regions
            .iter()
            .find(|entry| entry.path == [0, 0])
            .expect("missing fraction numerator whitespace mtext HitRegion");
        assert!(num_region.height > 0.0 && num_region.width > 0.0);
        assert_eq!(num_region.carets.len(), 2);
    }

    #[test]
    fn placeholder_marker_lays_out_as_baseline_aligned_cap_square_and_preserves_literal_square() {
        let font_pt = 12.0;
        let expected_height = 0.66 * font_pt;
        let expected_width = 0.74 * font_pt;

        // 1. Standalone placeholder `<math><mi data-eqntide-placeholder="true">□</mi></math>`:
        // cap-height 0.66em resting on baseline with 0.04em sidebearings (0.74em advance)
        // and zero drawn `U+25A1` ink.
        let root_placeholder = MathNode::parse(&format!(
            r#"<math><mi {PLACEHOLDER_ATTR}="true">□</mi></math>"#
        ))
        .unwrap();
        let (mask, preview) =
            render_interactive_alpha_scaled(&root_placeholder, font_pt, 1.0).unwrap();
        assert!(
            mask.alpha.iter().all(|&alpha| alpha == 0),
            "placeholder marker must not rasterize fallback U+25A1 ink"
        );
        let root_slot = preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .expect("missing placeholder HitRegion");
        assert!((root_slot.width - expected_width).abs() < 0.01);
        assert!((root_slot.height - expected_height).abs() < 0.01);
        assert!(
            (root_slot.y + root_slot.height - root_slot.baseline).abs() < 0.01,
            "placeholder bottom {} must rest on baseline {}",
            root_slot.y + root_slot.height,
            root_slot.baseline
        );

        // 2. Adjacent uppercase/accent framing `ABC + \widehat{□}` keeps baseline flush with `ABC`
        // and sizes `\widehat` around the placeholder box.
        let accented = MathNode::parse(&format!(
            r#"<math><mi>A</mi><mi>B</mi><mi>C</mi><mo>+</mo><mover accent="true"><mi {PLACEHOLDER_ATTR}="true">□</mi><mo stretchy="true">^</mo></mover></math>"#
        ))
        .unwrap();
        let accented_preview = render_interactive(&accented, font_pt).unwrap();
        let letter_a = accented_preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .unwrap();
        let hat_slot = accented_preview
            .regions
            .iter()
            .find(|region| region.path == [4, 0])
            .unwrap();
        let mover_region = accented_preview
            .regions
            .iter()
            .find(|region| region.path == [4])
            .unwrap();
        assert!((hat_slot.baseline - letter_a.baseline).abs() < 0.01);
        assert!((hat_slot.y + hat_slot.height - letter_a.baseline).abs() < 0.01);
        assert!((mover_region.width - expected_width).abs() < 0.01);

        // 3. Script and ScriptScript levels match STIXTwoMath ssty uppercase cap height
        // (0.71em at ssty=1, 0.74em at ssty=2) with 0.04em sidebearings.
        let constants = fonts().constants();
        let nested_scripts = MathNode::parse(&format!(
            r#"<math><msup><mi>H</mi><mi {PLACEHOLDER_ATTR}="true">□</mi></msup><msup><mi>H</mi><msup><mi>A</mi><mi {PLACEHOLDER_ATTR}="true">□</mi></msup></msup><msup><mi>H</mi><msup><mi>A</mi><mi>B</mi></msup></msup></math>"#
        ))
        .unwrap();
        let scripts_preview = render_interactive(&nested_scripts, font_pt).unwrap();
        let sup_slot = scripts_preview
            .regions
            .iter()
            .find(|region| region.path == [0, 1])
            .unwrap();
        let sup_sup_slot = scripts_preview
            .regions
            .iter()
            .find(|region| region.path == [1, 1, 1])
            .unwrap();
        let script_a = scripts_preview
            .regions
            .iter()
            .find(|region| region.path == [1, 1, 0])
            .unwrap();
        let script_script_b = scripts_preview
            .regions
            .iter()
            .find(|region| region.path == [2, 1, 1])
            .unwrap();
        let script_em = font_pt * constants.script_percent_scale_down;
        let script_script_em = font_pt * constants.script_script_percent_scale_down;
        assert!((sup_slot.width - 0.79 * script_em).abs() < 0.01);
        assert!((sup_slot.height - 0.71 * script_em).abs() < 0.01);
        assert!((sup_slot.height - script_a.height).abs() < 0.1);
        assert!((sup_sup_slot.width - 0.82 * script_script_em).abs() < 0.01);
        assert!((sup_sup_slot.height - 0.74 * script_script_em).abs() < 0.01);
        assert!((sup_sup_slot.height - script_script_b.height).abs() < 0.1);

        // 4. Literal `<mi>□</mi>` without `PLACEHOLDER_ATTR` preserves natural U+25A1 glyph rendering.
        let literal_square = MathNode::parse("<math><mi>□</mi></math>").unwrap();
        let (literal_mask, literal_preview) =
            render_interactive_alpha_scaled(&literal_square, font_pt, 1.0).unwrap();
        assert!(
            literal_mask.alpha.iter().any(|&alpha| alpha > 0),
            "literal <mi>□</mi> must keep drawing the U+25A1 glyph"
        );
        let literal_region = literal_preview
            .regions
            .iter()
            .find(|region| region.path == [0])
            .unwrap();
        assert!(literal_region.width > 0.85 * font_pt);
        assert!(
            literal_region.y + literal_region.height > literal_region.baseline + 0.10 * font_pt
        );
    }

    #[test]
    fn interactive_alpha_scales_above_one_preserving_points_and_clamping_large_formulas() {
        let frac = MathNode::parse("<math><mfrac><mi>x</mi><mn>2</mn></mfrac></math>").unwrap();
        let (mask_1x, preview_1x) = render_interactive_alpha_scaled(&frac, 12.0, 1.0).unwrap();
        let (mask_2x, preview_2x) = render_interactive_alpha_scaled(&frac, 12.0, 2.0).unwrap();

        assert!(mask_2x.width >= mask_1x.width * 2 - 2);
        assert!(mask_2x.height >= mask_1x.height * 2 - 2);
        assert!((preview_2x.preview.width_pt - preview_1x.preview.width_pt).abs() < 1e-4);
        assert!((preview_2x.preview.height_pt - preview_1x.preview.height_pt).abs() < 1e-4);
        assert_eq!(preview_2x.regions.len(), preview_1x.regions.len());
        for (reg_1x, reg_2x) in preview_1x.regions.iter().zip(preview_2x.regions.iter()) {
            assert_eq!(reg_1x.path, reg_2x.path);
            assert!((reg_1x.x - reg_2x.x).abs() < 1e-4);
            assert!((reg_1x.y - reg_2x.y).abs() < 1e-4);
            assert!((reg_1x.width - reg_2x.width).abs() < 1e-4);
            assert!((reg_1x.height - reg_2x.height).abs() < 1e-4);
            assert!((reg_1x.baseline - reg_2x.baseline).abs() < 1e-4);
        }

        // Wide formula requested at high scale clamps within max_side_px and MAX_PIXELS.
        let wide_children = (0..60).map(|_| MathNode::leaf("mi", "M")).collect();
        let wide = MathNode::with_children("math", wide_children);
        let (bounded_mask, bounded_preview) =
            render_interactive_alpha_bounded(&wide, 12.0, 3.0, 1024).unwrap();
        assert!(bounded_mask.width <= 1024);
        assert!(bounded_mask.height <= 1024);
        assert!((bounded_mask.width as usize) * (bounded_mask.height as usize) <= MAX_PIXELS);
        assert!(bounded_preview.preview.width_pt > 0.0);
    }

    #[test]
    fn render_and_measure_reject_invalid_font_sizes_and_non_finite_bounds() {
        let math = MathNode::parse("<math><mi>x</mi></math>").unwrap();
        for bad_pt in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -12.0,
            250.0,
        ] {
            assert!(
                measure(&math, bad_pt).is_err(),
                "measure must reject font_pt={bad_pt}"
            );
            assert!(
                render_preview(&math, bad_pt).is_err(),
                "render_preview must reject font_pt={bad_pt}"
            );
            assert!(
                render_interactive_alpha_scaled(&math, bad_pt, 1.0).is_err(),
                "render_interactive_alpha_scaled must reject font_pt={bad_pt}"
            );
        }
        assert!(render_alpha_fit(&math, f32::INFINITY, 100.0).is_err());
        assert!(render_alpha_fit(&math, 100.0, f32::NAN).is_err());
        assert!(render_alpha_fit(&math, 0.0, 100.0).is_err());
    }
}
