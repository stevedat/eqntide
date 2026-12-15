//! Bounded DPI-aware SVG palette atlases and template insertion.

use super::{App, PaletteAtlas, PaletteAtlasEntry};
use crate::{palette, settings::IconStyle};
use eframe::egui::{self, Pos2, Rect, Vec2};
use std::collections::HashMap;

impl App {
    /// Parses a LaTeX template snippet and inserts it at the current caret/selection.
    pub(super) fn insert_template(&mut self, source: &str) {
        match palette::template(source) {
            Ok(template) => {
                self.editor.insert_template(&template);
                self.mark_canvas_changed();
            }
            Err(err) => self.status = err,
        }
    }

    /// Clears old-scale artwork in all icon consumers, including inactive tabs.
    pub(super) fn sync_icon_scale(&mut self, ctx: &egui::Context) {
        if self.ui_icons.sync_scale(ctx) {
            self.palette_atlas = None;
            self.previous_palette_atlas = None;
            self.logo_texture = None;
        }
    }

    /// Builds only the selected category and reuses a two-set current-scale LRU cache.
    pub(super) fn ensure_palette_atlas(&mut self, ctx: &egui::Context) -> &PaletteAtlas {
        let sources = palette::items_for_ui_group(&self.category)
            .iter()
            .map(|item| item.2)
            .collect();
        self.ensure_palette_sources(ctx, sources, Vec2::new(40.0, 26.0))
    }

    /// Reuses or builds atlas pages for a category or virtualized shortcut row batch.
    pub(super) fn ensure_palette_sources(
        &mut self,
        ctx: &egui::Context,
        sources: Vec<&'static str>,
        logical_size: Vec2,
    ) -> &PaletteAtlas {
        self.sync_icon_scale(ctx);
        let pixel_size = crate::ui::svg::physical_size(logical_size, ctx.pixels_per_point());
        let max_texture_side = ctx.input(|input| input.max_texture_side);
        let icon_style = self.icon_style;
        let matches = |atlas: &PaletteAtlas| {
            atlas.sources == sources
                && atlas.pixel_size == pixel_size
                && atlas.max_texture_side == max_texture_side
                && atlas.icon_style == icon_style
        };
        if self
            .palette_atlas
            .as_ref()
            .is_none_or(|atlas| !matches(atlas))
        {
            if self.previous_palette_atlas.as_ref().is_some_and(matches) {
                std::mem::swap(&mut self.palette_atlas, &mut self.previous_palette_atlas);
            } else {
                let atlas = build_palette_atlas(
                    ctx,
                    sources,
                    logical_size,
                    pixel_size,
                    max_texture_side,
                    icon_style,
                );
                self.previous_palette_atlas = self.palette_atlas.replace(atlas);
            }
        }
        self.palette_atlas
            .as_ref()
            .expect("palette atlas is initialized")
    }

    /// Returns active palette page IDs for rendering assertions.
    #[cfg(test)]
    pub(super) fn palette_texture_ids(&self) -> std::collections::HashSet<egui::TextureId> {
        self.palette_atlas
            .iter()
            .flat_map(|atlas| {
                std::iter::once(atlas.texture.id())
                    .chain(atlas.extra_pages.iter().map(egui::TextureHandle::id))
            })
            .collect()
    }

    /// Returns the cached GPU texture ID for a Tabler UI icon in tests.
    #[cfg(test)]
    pub(super) fn ui_icon_texture_id(&self, name: &str) -> Option<egui::TextureId> {
        self.ui_icons.texture_id(name)
    }

    /// Returns the cached GPU texture ID for a sidebar category icon under the active style.
    #[cfg(test)]
    pub(super) fn sidebar_icon_texture_id(&self, name: &str) -> Option<egui::TextureId> {
        self.ui_icons.sidebar_texture_id(name, self.icon_style)
    }
}

/// Rasterizes a bounded source set into deterministic pages with transparent gutters.
fn build_palette_atlas(
    ctx: &egui::Context,
    sources: Vec<&'static str>,
    logical_size: Vec2,
    pixel_size: [usize; 2],
    max_texture_side: usize,
    icon_style: IconStyle,
) -> PaletteAtlas {
    let padding = ctx.pixels_per_point().ceil().max(1.0) as usize;
    let cell_width = pixel_size[0] + 2 * padding;
    let cell_height = pixel_size[1] + 2 * padding;
    assert!(
        cell_width <= max_texture_side && cell_height <= max_texture_side,
        "renderer must support one palette icon cell"
    );
    let columns = ((sources.len().max(1) as f32).sqrt().ceil() as usize)
        .min(max_texture_side / cell_width)
        .max(1);
    let rows_per_page = max_texture_side / cell_height;
    let capacity = columns * rows_per_page;
    let mut entries = HashMap::with_capacity(sources.len());
    let mut pages = Vec::new();
    for (page_index, chunk) in sources.chunks(capacity).enumerate() {
        let width = columns.min(chunk.len()) * cell_width;
        let height = chunk.len().div_ceil(columns) * cell_height;
        let mut image = egui::ColorImage::filled([width, height], egui::Color32::TRANSPARENT);
        for (index, source) in chunk.iter().enumerate() {
            let bytes = palette::source_svg_for_style(source, icon_style)
                .expect("catalog SVG source is embedded");
            let icon = crate::ui::svg::rasterize(bytes, pixel_size);
            let left = (index % columns) * cell_width + padding;
            let top = (index / columns) * cell_height + padding;
            for row in 0..pixel_size[1] {
                let destination = (top + row) * width + left;
                image.pixels[destination..destination + pixel_size[0]]
                    .copy_from_slice(&icon.pixels[row * pixel_size[0]..(row + 1) * pixel_size[0]]);
            }
        }
        let texture = ctx.load_texture(
            format!("palette-{page_index}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        for (index, &source) in chunk.iter().enumerate() {
            let left = (index % columns) * cell_width + padding;
            let top = (index / columns) * cell_height + padding;
            entries.insert(
                source,
                PaletteAtlasEntry {
                    uv: Rect::from_min_max(
                        Pos2::new(left as f32 / width as f32, top as f32 / height as f32),
                        Pos2::new(
                            (left + pixel_size[0]) as f32 / width as f32,
                            (top + pixel_size[1]) as f32 / height as f32,
                        ),
                    ),
                    texture_id: texture.id(),
                    display_size: logical_size,
                },
            );
        }
        pages.push(texture);
    }
    let texture = if pages.is_empty() {
        ctx.load_texture(
            "eqntide-palette-atlas-empty",
            egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]),
            egui::TextureOptions::LINEAR,
        )
    } else {
        pages.remove(0)
    };
    PaletteAtlas {
        texture,
        extra_pages: pages,
        entries,
        sources,
        pixel_size,
        max_texture_side,
        icon_style,
    }
}
