//! Opaque X11 drawing for hosts without a render node. Keep one bounded strip
//! of pixels and upload it to an X pixmap before swapping the complete frame.
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
};

use crate::{
    AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Background, BackgroundTag, BorderStyle,
    Bounds, Corners, DevicePixels, GpuSpecs, Hsla, PlatformAtlas, PrimitiveBatch, Quad,
    ScaledPixels, Scene, Size, TileId, TransformationMatrix,
};
use anyhow::{Result, ensure};
use blade_graphics::Extent;
use parking_lot::Mutex;
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::xproto::{self, ConnectionExt, CreateGCAux, ImageFormat},
    xcb_ffi::XCBConnection,
};

type Rect = Bounds<ScaledPixels>;
type Pixel = [u8; 4];

pub(super) fn supports_software(xcb: &XCBConnection) -> bool {
    let setup = xcb.setup();
    setup.image_byte_order == xproto::ImageOrder::LSB_FIRST
        && setup
            .pixmap_formats
            .iter()
            .any(|f| f.depth == 24 && f.bits_per_pixel == 32)
        && setup.roots.iter().all(|root| {
            root.allowed_depths.iter().any(|d| {
                d.depth == 24
                    && d.visuals.iter().any(|v| {
                        (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
                    })
            })
        })
}

struct Image {
    tile: AtlasTile,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Images {
    ids: HashMap<AtlasKey, u32>,
    data: HashMap<u32, Image>,
    next: u32,
    bytes: usize,
}

impl Images {
    // A replayed paint operation references its previous tile without another
    // atlas lookup. Retain all tiles in this scene, including clipped sprites.
    fn trim(&mut self, scene: &Scene) {
        if self.bytes <= 4 * 1024 * 1024 && self.data.len() <= 8192 {
            return;
        }
        let visible: HashSet<_> = scene
            .monochrome_sprites
            .iter()
            .map(|s| s.tile.tile_id.0)
            .chain(scene.polychrome_sprites.iter().map(|s| s.tile.tile_id.0))
            .collect();
        self.ids.retain(|_, id| visible.contains(id));
        self.data.retain(|id, _| visible.contains(id));
        self.bytes = self.data.values().map(|image| image.bytes.len()).sum();
    }
}

#[derive(Default)]
pub(super) struct SoftwareAtlas(Mutex<Images>);

impl PlatformAtlas for SoftwareAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: &AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        {
            let atlas = self.0.lock();
            if let Some(id) = atlas.ids.get(key) {
                return Ok(Some(atlas.data[id].tile.clone()));
            }
        }
        let Some((size, bytes)) = build()? else {
            return Ok(None);
        };
        let kind = key.texture_kind();
        let stride = if kind == AtlasTextureKind::Monochrome {
            1
        } else {
            4
        };
        let pixels =
            u64::from(u32::try_from(size.width.0)?) * u64::from(u32::try_from(size.height.0)?);
        ensure!(
            pixels * stride == bytes.len() as u64,
            "Invalid sprite length"
        );
        let mut atlas = self.0.lock();
        if let Some(id) = atlas.ids.get(key) {
            return Ok(Some(atlas.data[id].tile.clone()));
        }
        let id = atlas.next;
        atlas.next = id
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("Sprite limit reached"))?;
        let tile = AtlasTile {
            texture_id: AtlasTextureId { index: 0, kind },
            tile_id: TileId(id),
            padding: 0,
            bounds: Bounds::new(Default::default(), size),
        };
        atlas.bytes += bytes.len();
        atlas.ids.insert(key.clone(), id);
        atlas.data.insert(
            id,
            Image {
                tile: tile.clone(),
                bytes: bytes.into_owned(),
            },
        );
        Ok(Some(tile))
    }

    fn remove(&self, key: &AtlasKey) {
        let mut atlas = self.0.lock();
        if let Some(id) = atlas.ids.remove(key) {
            if let Some(image) = atlas.data.remove(&id) {
                atlas.bytes -= image.bytes.len();
            }
        }
    }
}

pub(super) struct SoftwareRenderer {
    pub(super) atlas: Arc<SoftwareAtlas>,
    pub(super) size: Extent,
    connection: Rc<XCBConnection>,
    window: u32,
    gc: u32,
    pixmap: Option<u32>,
    pixels: Vec<u8>,
    fonts: ([f32; 4], f32),
}

impl SoftwareRenderer {
    pub(super) fn new(connection: Rc<XCBConnection>, window: u32, size: Extent) -> Result<Self> {
        let gc = connection.generate_id()?;
        connection
            .create_gc(gc, window, &CreateGCAux::new().graphics_exposures(0))?
            .check()?;
        log::info!("Using the X11 software renderer");
        Ok(Self {
            connection,
            window,
            gc,
            size,
            pixmap: None,
            pixels: Vec::new(),
            fonts: crate::platform::blade::RenderingParameters::font_parameters(),
            atlas: Arc::default(),
        })
    }

    pub(super) fn resize(&mut self, size: Size<DevicePixels>) {
        let width = size.width.0.max(1) as u32;
        let height = size.height.0.max(1) as u32;
        if (width, height) != (self.size.width, self.size.height) {
            self.size.width = width;
            self.size.height = height;
            self.release_pixmap();
        }
    }

    fn release_pixmap(&mut self) {
        if let Some(id) = self.pixmap.take() {
            let _ = self.connection.free_pixmap(id);
        }
    }

    pub(super) fn specs(&self) -> GpuSpecs {
        GpuSpecs {
            is_software_emulated: true,
            device_name: "CPU".into(),
            driver_name: "X11".into(),
            driver_info: "Software renderer".into(),
        }
    }

    pub(super) fn draw(&mut self, scene: &Scene) -> Result<()> {
        let xcb = &self.connection;
        let width = u16::try_from(self.size.width)?;
        let height = u16::try_from(self.size.height)?;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let target = if let Some(id) = self.pixmap {
            id
        } else {
            let id = xcb.generate_id()?;
            xcb.create_pixmap(24, id, self.window, width, height)?
                .check()?;
            self.pixmap = Some(id);
            id
        };
        let stride = usize::from(width) * 4;
        let rows = (xcb
            .maximum_request_bytes()
            .saturating_sub(64)
            .min(4 * 1024 * 1024)
            / stride)
            .max(1);
        let mut atlas = self.atlas.0.lock();
        atlas.trim(scene);
        for start in (0..usize::from(height)).step_by(rows) {
            let end = (start + rows).min(usize::from(height));
            let count = (end - start) * stride;
            if self.pixels.len() < count {
                self.pixels.resize(count, 0);
            }
            self.pixels[..count].fill(0);
            let mut frame = Frame {
                width: usize::from(width),
                start,
                end,
                data: &mut self.pixels[..count],
                fonts: self.fonts,
            };
            frame.render(scene, &atlas);
            xcb.put_image(
                ImageFormat::Z_PIXMAP,
                target,
                self.gc,
                width,
                (end - start) as u16,
                0,
                i16::try_from(start)?,
                0,
                24,
                &self.pixels[..count],
            )?;
        }
        xcb.copy_area(target, self.window, self.gc, 0, 0, 0, 0, width, height)?;
        xcb.flush()?;
        Ok(())
    }
}

impl Drop for SoftwareRenderer {
    fn drop(&mut self) {
        self.release_pixmap();
        let _ = self.connection.free_gc(self.gc);
    }
}

fn color(value: Hsla) -> Pixel {
    let rgba = value.to_rgb();
    [rgba.b, rgba.g, rgba.r, rgba.a].map(|value| (value * 255. + 0.5) as u8)
}

fn blend(target: &mut [u8], src: Pixel, coverage: f32) {
    let alpha = (f32::from(src[3]) * coverage.clamp(0., 1.) + 0.5) as u32;
    if alpha == 0 {
        return;
    }
    if alpha == 255 {
        target.copy_from_slice(&src);
        return;
    }
    for c in 0..3 {
        target[c] =
            ((u32::from(src[c]) * alpha + u32::from(target[c]) * (255 - alpha) + 127) / 255) as u8;
    }
}

#[derive(Clone, Copy)]
struct Box2 {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}
impl From<Rect> for Box2 {
    fn from(r: Rect) -> Self {
        Self {
            left: r.origin.x.0,
            top: r.origin.y.0,
            right: r.origin.x.0 + r.size.width.0,
            bottom: r.origin.y.0 + r.size.height.0,
        }
    }
}

impl Box2 {
    fn clip(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
    fn distance(self, x: f32, y: f32, corners: Corners<ScaledPixels>) -> f32 {
        let dx = (x - self.left).min(self.right - x);
        let dy = (y - self.top).min(self.bottom - y);
        let r = match (
            x * 2. < self.right + self.left,
            y * 2. < self.top + self.bottom,
        ) {
            (true, true) => corners.top_left,
            (false, true) => corners.top_right,
            (true, false) => corners.bottom_left,
            (false, false) => corners.bottom_right,
        }
        .0
        .min((self.right - self.left) * 0.5)
        .min((self.bottom - self.top) * 0.5);
        if dx >= r || dy >= r {
            return dx.min(dy);
        }
        r - ((r - dx) * (r - dx) + (r - dy) * (r - dy)).sqrt()
    }
}

enum Fill {
    Solid(Pixel),
    Gradient {
        stops: [Pixel; 2],
        a: f32,
        b: f32,
        c: f32,
    },
    Pattern {
        color: Pixel,
        period: f32,
        width: f32,
    },
}

impl Fill {
    fn new(bg: Background, r: Box2) -> Self {
        match bg.tag {
            BackgroundTag::Solid => Self::Solid(color(bg.solid)),
            BackgroundTag::LinearGradient => {
                let [s, t] = bg.colors;
                let (sy, cx) = (bg.gradient_angle_or_pattern_height - 90.)
                    .to_radians()
                    .sin_cos();
                let x = cx * (r.right - r.left);
                let y = sy * (r.bottom - r.top);
                let den = ((x * x + y * y) * (t.percentage - s.percentage)).max(1e-6);
                let a = x / den;
                let b = y / den;
                let c = (0.5 - s.percentage) / (t.percentage - s.percentage).max(1e-6)
                    - a * (r.right + r.left) * 0.5
                    - b * (r.top + r.bottom) * 0.5;
                Self::Gradient {
                    stops: [color(s.color), color(t.color)],
                    a,
                    b,
                    c,
                }
            }
            BackgroundTag::PatternSlash => {
                let value = bg.gradient_angle_or_pattern_height;
                let width = (value / 65535.).floor() / 255.;
                Self::Pattern {
                    color: color(bg.solid),
                    width,
                    period: (width + (value % 65535.) / 255.).max(0.01),
                }
            }
        }
    }
    fn at(&self, x: f32, y: f32) -> Pixel {
        match *self {
            Self::Solid(c) => c,
            Self::Gradient {
                stops: [lo, hi],
                a,
                b,
                c,
            } => {
                let f = (x * a + y * b + c).clamp(0., 1.);
                std::array::from_fn(|i| (lo[i] as f32 * (1. - f) + hi[i] as f32 * f + 0.5) as u8)
            }
            Self::Pattern {
                color,
                period,
                width,
            } => {
                if ((x + y) * std::f32::consts::FRAC_1_SQRT_2).rem_euclid(period) < width {
                    color
                } else {
                    [0; 4]
                }
            }
        }
    }
}

struct Frame<'a> {
    width: usize,
    start: usize,
    end: usize,
    data: &'a mut [u8],
    fonts: ([f32; 4], f32),
}

impl Frame<'_> {
    fn visit(&mut self, clip: Box2, mut paint: impl FnMut(f32, f32, &mut [u8])) {
        let x0 = (clip.left - 0.5).ceil() as usize;
        let x1 = self.width.min((clip.right - 0.5).ceil() as usize);
        if x0 >= x1 {
            return;
        }
        let y0 = self.start.max((clip.top - 0.5).ceil() as usize);
        let y1 = self.end.min((clip.bottom - 0.5).ceil() as usize);
        for y in y0..y1 {
            let row = (y - self.start) * self.width;
            for (i, target) in self.data[(row + x0) * 4..(row + x1) * 4]
                .chunks_exact_mut(4)
                .enumerate()
            {
                paint((x0 + i) as f32 + 0.5, y as f32 + 0.5, target);
            }
        }
    }

    fn quad(&mut self, q: &Quad) {
        let rect = Box2::from(q.bounds);
        let clip = rect.clip(q.content_mask.bounds.into());
        let fill = Fill::new(q.background, rect);
        let w = q.border_widths;
        let border = color(q.border_color);
        let inner = Box2 {
            left: rect.left + w.left.0,
            top: rect.top + w.top.0,
            right: rect.right - w.right.0,
            bottom: rect.bottom - w.bottom.0,
        };
        let dashed = matches!(q.border_style, BorderStyle::Dashed);
        if (border[3] == 0 || w == Default::default()) && q.corner_radii == Corners::default() {
            if let Fill::Solid(src) = fill {
                if src[3] == 0 {
                    return;
                }
                if src[3] == 255 {
                    self.visit(clip, |_, _, pixel| pixel.copy_from_slice(&src));
                } else {
                    self.visit(clip, |_, _, pixel| blend(pixel, src, 1.));
                }
                return;
            }
        }
        let inner_radii = Corners {
            top_left: ScaledPixels((q.corner_radii.top_left.0 - w.top.0.max(w.left.0)).max(0.)),
            top_right: ScaledPixels((q.corner_radii.top_right.0 - w.top.0.max(w.right.0)).max(0.)),
            bottom_left: ScaledPixels(
                (q.corner_radii.bottom_left.0 - w.bottom.0.max(w.left.0)).max(0.),
            ),
            bottom_right: ScaledPixels(
                (q.corner_radii.bottom_right.0 - w.bottom.0.max(w.right.0)).max(0.),
            ),
        };
        self.visit(clip, |x, y, pixel| {
            let outer = (rect.distance(x, y, q.corner_radii) + 0.5).clamp(0., 1.);
            blend(pixel, fill.at(x, y), outer);
            if border[3] > 0 && (!dashed || (x + y).rem_euclid(6.) < 3.) {
                blend(
                    pixel,
                    border,
                    outer - (inner.distance(x, y, inner_radii) + 0.5).clamp(0., 1.),
                );
            }
        });
    }
    fn path(&mut self, path: &crate::Path<ScaledPixels>) {
        use resvg::tiny_skia::{FillRule, Mask, PathBuilder, Transform};
        let bounds = Box2::from(path.bounds);
        let clip = bounds.clip(path.content_mask.bounds.into()).clip(Box2 {
            left: 0.,
            top: self.start as f32,
            right: self.width as f32,
            bottom: self.end as f32,
        });
        if clip.right <= clip.left || clip.bottom <= clip.top {
            return;
        }
        let x0 = clip.left.floor();
        let y0 = clip.top.floor();
        let w = (clip.right.ceil() - x0) as u32;
        let h = (clip.bottom.ceil() - y0) as u32;
        let mut builder = PathBuilder::new();
        for tri in path.vertices.chunks_exact(3) {
            let a = tri[0].xy_position;
            let b = tri[1].xy_position;
            let c = tri[2].xy_position;
            builder.move_to(a.x.0, a.y.0);
            if tri[1].st_position.x == 0.5 {
                builder.quad_to(b.x.0, b.y.0, c.x.0, c.y.0);
            } else {
                builder.line_to(b.x.0, b.y.0);
                builder.line_to(c.x.0, c.y.0);
            }
            builder.close();
        }
        let Some(shape) = builder.finish() else {
            return;
        };
        let Some(mut mask) = Mask::new(w, h) else {
            return;
        };
        mask.fill_path(
            &shape,
            FillRule::EvenOdd,
            true,
            Transform::from_translate(-x0, -y0),
        );
        let fill = Fill::new(path.color, bounds);
        self.visit(clip, |x, y, pixel| {
            let alpha = mask.data()[(y - y0) as usize * w as usize + (x - x0) as usize];
            blend(pixel, fill.at(x, y), f32::from(alpha) / 255.);
        });
    }

    fn render(&mut self, scene: &Scene, atlas: &Images) {
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Quads(quads) => {
                    for quad in quads {
                        self.quad(quad);
                    }
                }
                PrimitiveBatch::Shadows(shadows) => {
                    for shadow in shadows {
                        let bounds = Box2::from(shadow.bounds);
                        let sigma = shadow.blur_radius.0.max(0.5);
                        let r = 3. * sigma;
                        let area = Box2 {
                            left: bounds.left - r,
                            top: bounds.top - r,
                            right: bounds.right + r,
                            bottom: bounds.bottom + r,
                        };
                        let src = color(shadow.color);
                        self.visit(
                            area.clip(shadow.content_mask.bounds.into()),
                            |x, y, pixel| {
                                let t = (bounds.distance(x, y, shadow.corner_radii) / (4. * sigma)
                                    + 0.5)
                                    .clamp(0., 1.);
                                blend(pixel, src, t * t * (3. - 2. * t));
                            },
                        );
                    }
                }
                PrimitiveBatch::Paths(paths) => {
                    for path in paths {
                        self.path(path);
                    }
                }
                PrimitiveBatch::Underlines(lines) => {
                    for line in lines {
                        let r = Box2::from(line.bounds);
                        let src = color(line.color);
                        self.visit(r.clip(line.content_mask.bounds.into()), |x, y, pixel| {
                            let coverage = if line.wavy == 0 {
                                1.
                            } else {
                                let wave = (x / (line.thickness.0.max(1.) * 1.5)).sin();
                                let mid =
                                    (r.bottom + r.top) * 0.5 + wave * (r.bottom - r.top) * 0.3;
                                (line.thickness.0 + 1.) * 0.5 - (y - mid).abs()
                            };
                            blend(pixel, src, coverage);
                        });
                    }
                }
                PrimitiveBatch::MonochromeSprites { sprites, .. } => {
                    for s in sprites {
                        let Some(image) = atlas.data.get(&s.tile.tile_id.0) else {
                            continue;
                        };
                        if image.tile.texture_id.kind != AtlasTextureKind::Monochrome {
                            continue;
                        }
                        let src = color(s.color);
                        // Match the contrast and gamma correction used by the GPU text shader.
                        let (g, contrast) = self.fonts;
                        let b =
                            (0.30 * src[2] as f32 + 0.59 * src[1] as f32 + 0.11 * src[0] as f32)
                                / 255.;
                        let k = contrast * (4. * (0.75 - b)).clamp(0., 1.);
                        let adjust = g[0] * b + g[1];
                        let bias = g[2] * b + g[3];
                        let rect = Box2::from(s.bounds);
                        let clip = Box2::from(s.content_mask.bounds);
                        let [tx, ty] = s.transformation.translation;
                        let [[a, b], [c, d]] = s.transformation.rotation_scale;
                        let det = a * d - b * c;
                        if det.abs() < f32::EPSILON {
                            continue;
                        }
                        let mapped = if s.transformation == TransformationMatrix::unit() {
                            rect
                        } else {
                            let mid_x = (rect.left + rect.right) * 0.5;
                            let mid_y = (rect.top + rect.bottom) * 0.5;
                            let dx = rect.right - mid_x;
                            let dy = rect.bottom - mid_y;
                            let x = mid_x * a + mid_y * b + tx;
                            let y = mid_x * c + mid_y * d + ty;
                            let w = a.abs() * dx + b.abs() * dy;
                            let h = c.abs() * dx + d.abs() * dy;
                            Box2 {
                                left: x - w,
                                top: y - h,
                                right: x + w,
                                bottom: y + h,
                            }
                        };
                        self.visit(mapped.clip(clip), |x, y, pixel| {
                            let sx = ((x - tx) * d - (y - ty) * b) / det;
                            let sy = ((y - ty) * a - (x - tx) * c) / det;
                            if let Some(index) = image.offset(rect, sx, sy) {
                                let alpha = image.bytes[index] as f32 / 255.;
                                let a = alpha * (k + 1.) / (alpha * k + 1.);
                                blend(pixel, src, a + a * (1. - a) * (a * adjust + bias));
                            }
                        });
                    }
                }
                PrimitiveBatch::PolychromeSprites { sprites, .. } => {
                    for s in sprites {
                        let Some(image) = atlas.data.get(&s.tile.tile_id.0) else {
                            continue;
                        };
                        if image.tile.texture_id.kind != AtlasTextureKind::Polychrome {
                            continue;
                        }
                        let rect = Box2::from(s.bounds);
                        self.visit(rect.clip(s.content_mask.bounds.into()), |x, y, pixel| {
                            if let Some(index) = image.offset(rect, x, y) {
                                let mut src = [0u8; 4];
                                src.copy_from_slice(&image.bytes[index * 4..index * 4 + 4]);
                                if s.grayscale {
                                    let l = (src[0] as f32 * 0.0722
                                        + src[1] as f32 * 0.7152
                                        + src[2] as f32 * 0.2126)
                                        as u8;
                                    src[..3].fill(l);
                                }
                                blend(
                                    pixel,
                                    src,
                                    s.opacity
                                        * (rect.distance(x, y, s.corner_radii) + 0.5).clamp(0., 1.),
                                );
                            }
                        });
                    }
                }
                // Native video surfaces are only produced on macOS.
                PrimitiveBatch::Surfaces(_) => {}
            }
        }
    }
}

impl Image {
    fn offset(&self, r: Box2, x: f32, y: f32) -> Option<usize> {
        if x < r.left || y < r.top || x >= r.right || y >= r.bottom {
            return None;
        }
        let size = self.tile.bounds.size;
        let width = size.width.0 as usize;
        let height = size.height.0 as usize;
        let u = ((x - r.left) / (r.right - r.left) * width as f32) as usize;
        let v = ((y - r.top) / (r.bottom - r.top) * height as f32) as usize;
        (u < width && v < height).then_some(v * width + u)
    }
}
