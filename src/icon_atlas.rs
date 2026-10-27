//! Icons and thumbnails in a few big textures instead of one GL texture each (Start's app
//! icons, Files' type icons and thumbnails). The Intel GL
//! driver takes about a megabyte for every texture however small: ~250 icons of 52 px
//! were ~244 MB of the shell's memory, from the first paint of Start on. Here an icon is a
//! region of a 1024 × 1024 page (shelf packing, a pixel of gap so linear filtering does not
//! bleed a neighbour in); two pages hold the whole Start.

use std::collections::HashMap;

use egui::{Color32, ColorImage, Image, Pos2, Rect, TextureHandle, TextureId, TextureOptions, Vec2};

/// An atlas kept in an egui context's data (Files: one per window).
pub type SharedAtlas = std::sync::Arc<std::sync::Mutex<IconAtlas>>;

const PAGE: usize = 1024;
const GAP: usize = 1;

/// An icon in the atlas: its page's texture and where on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtlasIcon {
    id: TextureId,
    uv: Rect,
    /// Its own size in pixels.
    size: Vec2,
}

impl AtlasIcon {
    pub fn size(&self) -> Vec2 {
        self.size
    }

    /// The icon drawn at `size`.
    pub fn image(&self, size: Vec2) -> Image<'static> {
        Image::new((self.id, size)).uv(self.uv)
    }
}

struct Page {
    texture: TextureHandle,
    /// Shelf packing: the next free spot and the height of the current row.
    x: usize,
    y: usize,
    row: usize,
}

#[derive(Default)]
pub struct IconAtlas {
    pages: Vec<Page>,
    icons: HashMap<String, AtlasIcon>,
}

impl IconAtlas {
    pub fn contains_key(&self, key: &str) -> bool {
        self.icons.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<AtlasIcon> {
        self.icons.get(key).copied()
    }

    /// Pages in use (each 1024 × 1024, 4 MB).
    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    /// Put `rgba` (`width` × `height`) in under `key`; `false` if it cannot go in (bigger
    /// than a page, or the pixels do not match the size).
    pub fn insert(&mut self, ctx: &egui::Context, key: String, rgba: &[u8], width: usize, height: usize) -> bool {
        if width == 0 || height == 0 || width > PAGE || height > PAGE || rgba.len() != width * height * 4 {
            return false;
        }
        if self.icons.contains_key(&key) {
            return true;
        }
        let page = self.place(ctx, width, height);
        let p = &mut self.pages[page];
        let (x, y) = (p.x, p.y);
        p.texture.set_partial(
            [x, y],
            ColorImage::from_rgba_unmultiplied([width, height], rgba),
            TextureOptions::LINEAR,
        );
        p.x += width + GAP;
        p.row = p.row.max(height);
        let scale = 1.0 / PAGE as f32;
        let uv = Rect::from_min_size(
            Pos2::new(x as f32 * scale, y as f32 * scale),
            Vec2::new(width as f32 * scale, height as f32 * scale),
        );
        self.icons.insert(key, AtlasIcon { id: p.texture.id(), uv, size: Vec2::new(width as f32, height as f32) });
        true
    }

    /// The page (and on it the spot, moved to a new row when needed) for a `w` × `h` icon.
    fn place(&mut self, ctx: &egui::Context, w: usize, h: usize) -> usize {
        if let Some(i) = self.pages.len().checked_sub(1) {
            let p = &mut self.pages[i];
            if p.x + w > PAGE {
                p.y += p.row + GAP;
                p.x = 0;
                p.row = 0;
            }
            if p.y + h <= PAGE {
                return i;
            }
        }
        let name = format!("liteshell-start-atlas-{}", self.pages.len());
        let texture = ctx.load_texture(name, ColorImage::filled([PAGE, PAGE], Color32::TRANSPARENT), TextureOptions::LINEAR);
        self.pages.push(Page { texture, x: 0, y: 0, row: 0 });
        self.pages.len() - 1
    }
}
