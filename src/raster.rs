//! Draws egui's triangles on the CPU. A GPU backend would load the whole graphics
//! driver (50 MB and more) for a window this small.

use egui::epaint::{ImageData, Primitive, Vertex};
use egui::{ClippedPrimitive, Color32, TextureId, TexturesDelta};
use std::collections::HashMap;

struct Texture {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Texture>,
}

/// The drawing target: 0x00RRGGBB pixels, as softbuffer wants them.
pub struct Target<'a> {
    pub pixels: &'a mut [u32],
    pub width: usize,
    pub height: usize,
}

/// Pixel bounds [x0, y0, x1, y1), already inside the target.
type Clip = [usize; 4];

impl Raster {
    pub fn update_textures(&mut self, delta: &TexturesDelta) {
        for (id, d) in &delta.set {
            let ImageData::Color(image) = &d.image;
            let [w, h] = image.size;
            match d.pos {
                None => {
                    self.textures.insert(*id, Texture { size: [w, h], pixels: image.pixels.clone() });
                }
                Some([x, y]) => {
                    if let Some(t) = self.textures.get_mut(id) {
                        for row in 0..h {
                            let at = (y + row) * t.size[0] + x;
                            t.pixels[at..at + w].copy_from_slice(&image.pixels[row * w..(row + 1) * w]);
                        }
                    }
                }
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    pub fn paint(&self, target: &mut Target, primitives: &[ClippedPrimitive], scale: f32) {
        for ClippedPrimitive { clip_rect, primitive } in primitives {
            let Primitive::Mesh(mesh) = primitive else { continue };
            let Some(texture) = self.textures.get(&mesh.texture_id) else { continue };
            let px = |v: f32, max: usize| (v * scale).round().clamp(0.0, max as f32) as usize;
            let clip = [
                px(clip_rect.min.x, target.width),
                px(clip_rect.min.y, target.height),
                px(clip_rect.max.x, target.width),
                px(clip_rect.max.y, target.height),
            ];
            for t in mesh.indices.chunks_exact(3) {
                let v = [0, 1, 2].map(|i| {
                    let mut v = mesh.vertices[t[i] as usize];
                    v.pos.x *= scale;
                    v.pos.y *= scale;
                    v
                });
                triangle(target, clip, texture, v);
            }
        }
    }
}

/// Where edge `a`-`b` crosses height `y`. Always worked out from the upper end, so two
/// triangles sharing an edge agree on it and no pixel is drawn twice or missed.
fn cross(a: &Vertex, b: &Vertex, y: f32) -> Option<f32> {
    let (a, b) = if (a.pos.y, a.pos.x) <= (b.pos.y, b.pos.x) { (a.pos, b.pos) } else { (b.pos, a.pos) };
    (a.y <= y && y < b.y).then(|| a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y))
}

fn triangle(out: &mut Target, clip: Clip, texture: &Texture, v: [Vertex; 3]) {
    let [a, b, c] = &v;
    let area = (b.pos - a.pos).x * (c.pos - a.pos).y - (b.pos - a.pos).y * (c.pos - a.pos).x;
    if area == 0.0 || !area.is_finite() {
        return;
    }
    // Pixel centres are at +0.5, and a centre exactly on the far edge is outside.
    let first = |x: f32, lo: usize| ((x - 0.5).ceil().max(lo as f32)) as usize;
    let top = v.iter().map(|p| p.pos.y).fold(f32::INFINITY, f32::min);
    let bottom = v.iter().map(|p| p.pos.y).fold(f32::NEG_INFINITY, f32::max);
    let (tw, th) = (texture.size[0], texture.size[1]);
    let texel = |u: f32, v: f32| {
        let x = ((u * tw as f32).max(0.0) as usize).min(tw - 1);
        let y = ((v * th as f32).max(0.0) as usize).min(th - 1);
        texture.pixels[y * tw + x]
    };
    let flat = (a.uv == b.uv && b.uv == c.uv && a.color == b.color && b.color == c.color)
        .then(|| multiply(a.color, texel(a.uv.x, a.uv.y)));
    if flat.is_some_and(|f| f == Color32::TRANSPARENT) {
        return;
    }

    for y in first(top, clip[1])..first(bottom, clip[1]).min(clip[3]) {
        let cy = y as f32 + 0.5;
        let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
        for x in [cross(a, b, cy), cross(b, c, cy), cross(c, a, cy)].into_iter().flatten() {
            left = left.min(x);
            right = right.max(x);
        }
        if left >= right {
            continue;
        }
        let (x0, x1) = (first(left, clip[0]), first(right, clip[0]).min(clip[2]));
        if x0 >= x1 {
            continue;
        }
        let row = &mut out.pixels[y * out.width + x0..y * out.width + x1];
        if let Some(color) = flat {
            if color.a() == 255 {
                row.fill(pack(color));
            } else {
                row.iter_mut().for_each(|p| *p = blend(color, *p));
            }
            continue;
        }
        for (i, p) in row.iter_mut().enumerate() {
            let (dx, dy) = ((x0 + i) as f32 + 0.5 - a.pos.x, cy - a.pos.y);
            let wb = (dx * (c.pos.y - a.pos.y) - dy * (c.pos.x - a.pos.x)) / area;
            let wc = (dy * (b.pos.x - a.pos.x) - dx * (b.pos.y - a.pos.y)) / area;
            let wa = 1.0 - wb - wc;
            let uv = [wa * a.uv.x + wb * b.uv.x + wc * c.uv.x, wa * a.uv.y + wb * b.uv.y + wc * c.uv.y];
            let mix = |k: usize| {
                let f = |v: &Vertex| v.color.to_array()[k] as f32;
                (wa * f(a) + wb * f(b) + wc * f(c) + 0.5).clamp(0.0, 255.0) as u8
            };
            let color = if a.color == b.color && b.color == c.color {
                a.color
            } else {
                Color32::from_rgba_premultiplied(mix(0), mix(1), mix(2), mix(3))
            };
            *p = blend(multiply(color, texel(uv[0], uv[1])), *p);
        }
    }
}

fn mul(a: u32, b: u32) -> u32 {
    (a * b + 127) / 255
}

fn multiply(a: Color32, b: Color32) -> Color32 {
    if b == Color32::WHITE {
        return a;
    }
    let (a, b) = (a.to_array(), b.to_array());
    let m = |k: usize| mul(a[k] as u32, b[k] as u32) as u8;
    Color32::from_rgba_premultiplied(m(0), m(1), m(2), m(3))
}

fn pack(c: Color32) -> u32 {
    (c.r() as u32) << 16 | (c.g() as u32) << 8 | c.b() as u32
}

/// `src` (premultiplied) over an opaque pixel.
fn blend(src: Color32, dst: u32) -> u32 {
    let keep = 255 - src.a() as u32;
    let ch = |s: u8, shift: u32| (s as u32 + mul(dst >> shift & 255, keep)).min(255) << shift;
    ch(src.r(), 16) | ch(src.g(), 8) | ch(src.b(), 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, Pos2};

    fn quad(p: [Pos2; 4], color: Color32) -> Vec<u32> {
        let texture = Texture { size: [1, 1], pixels: vec![Color32::WHITE] };
        let mut pixels = vec![0; 64];
        let mut t = Target { pixels: &mut pixels, width: 8, height: 8 };
        let v = p.map(|pos| Vertex { pos, uv: pos2(0.0, 0.0), color });
        triangle(&mut t, [0, 0, 8, 8], &texture, [v[0], v[1], v[2]]);
        triangle(&mut t, [0, 0, 8, 8], &texture, [v[0], v[2], v[3]]);
        pixels
    }

    #[test]
    fn fills_exactly_the_rectangle_without_a_seam() {
        // Half transparent, so a pixel drawn twice along the diagonal would stand out.
        let c = Color32::from_rgba_premultiplied(100, 0, 0, 128);
        let px = quad([pos2(1.0, 2.0), pos2(7.0, 2.0), pos2(7.0, 6.0), pos2(1.0, 6.0)], c);
        for y in 0..8 {
            for x in 0..8 {
                let inside = (1..7).contains(&x) && (2..6).contains(&y);
                assert_eq!(px[y * 8 + x], if inside { 100 << 16 } else { 0 }, "{x},{y}");
            }
        }
    }

    #[test]
    fn stays_inside_the_target() {
        let px = quad([pos2(-50.0, -50.0), pos2(90.0, -50.0), pos2(90.0, 90.0), pos2(-50.0, 90.0)], Color32::WHITE);
        assert!(px.iter().all(|&p| p == 0xFF_FFFF));
    }

    #[test]
    fn blends_premultiplied() {
        assert_eq!(blend(Color32::from_rgba_premultiplied(128, 0, 0, 128), 0x0000FF), 0x80007F);
        assert_eq!(blend(Color32::from_rgb(1, 2, 3), 0xFFFFFF), 0x010203);
    }
}
