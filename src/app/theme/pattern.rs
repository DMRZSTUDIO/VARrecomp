//! One small repeating alpha mask per patterned theme. The toolbar and footer
//! share it, including after a window resize or a round trip through Settings.
use super::Theme;
use eframe::egui::{self, Color32, ColorImage, Mesh, TextureHandle, Ui, Vec2, epaint::Vertex};
use std::f32::consts::{FRAC_PI_2, TAU};

const SCALE: i32 = 2;
const STRIPS: u32 = 16;

// Rasterize the same four petals and diagonal links as the design preview.
// Wrap the ends of each link across the boundary to avoid seams between tiles.
fn mask(step: i32) -> ColorImage {
    let side = step * SCALE;
    let mut image = ColorImage::filled([side as usize; 2], Color32::TRANSPARENT);
    let mut line = |a: Vec2, b: Vec2| {
        let direction = b - a;
        let extent = direction.length_sq();
        let half_width = 0.425 * SCALE as f32;
        let pad = Vec2::splat(half_width + 0.5);
        let lo = (a.min(b) - pad).floor();
        let hi = (a.max(b) + pad).ceil();
        for y in lo.y as i32..hi.y as i32 {
            for x in lo.x as i32..hi.x as i32 {
                let sample = egui::vec2(x as f32 + 0.5, y as f32 + 0.5) - a;
                let t = (sample.dot(direction) / extent).clamp(0., 1.);
                let coverage = (half_width + 0.5 - (sample - direction * t).length()).clamp(0., 1.);
                let index = y.rem_euclid(side) * side + x.rem_euclid(side);
                let pixel = &mut image.pixels[index as usize];
                let alpha = (255. * coverage).round() as u8;
                if pixel.a() < alpha {
                    *pixel = Color32::from_white_alpha(alpha);
                }
            }
        }
    };
    let point = |angle, r: f32| {
        Vec2::splat(side as f32 * 0.5) + Vec2::angled(angle) * (side as f32 * 0.49 * r)
    };
    let mut prev = point(0., 1.);
    for i in 1..=56 {
        let angle = i as f32 * TAU / 56.;
        let next = point(angle, 0.29 + 0.71 * (angle * 2.).cos().abs().powf(0.56));
        line(prev, next);
        prev = next;
    }
    for i in 0..4 {
        let angle = (i as f32 + 0.5) * FRAC_PI_2;
        let mid = point(angle, 0.71);
        line(point(angle, 0.29), mid);
        line(mid, point(angle - 0.4, 1.1));
        line(mid, point(angle + 0.4, 1.1));
    }
    image
}

fn tile(ctx: &egui::Context, step: i32) -> TextureHandle {
    let key = egui::Id::unique(("dmrz-panel", step));
    if let Some(texture) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return texture;
    }
    let texture = ctx.load_texture(
        "dmrz-panel",
        mask(step),
        egui::TextureOptions::LINEAR_REPEAT,
    );
    ctx.data_mut(|d| d.insert_temp(key, texture.clone()));
    texture
}

pub(crate) fn panel(ui: &Ui, footer: bool) {
    let theme = super::current(ui.ctx()).unwrap_or_default();
    let step = match theme {
        Theme::Classic => 22,
        Theme::Premium => 39,
        _ => return,
    };
    let area = egui::Frame::side_top_panel(ui.style())
        .outer_rect(ui.max_rect())
        .intersect(ui.clip_rect());
    if !area.is_positive() || !area.is_finite() {
        return;
    }
    let texture = tile(ui.ctx(), step);
    let mut mesh = Mesh::with_texture(texture.id());
    mesh.vertices.reserve(2 * (STRIPS + 1) as usize);
    mesh.indices.reserve(6 * STRIPS as usize);
    // A fixed number of vertices conveys the falloff even on a wide screen.
    // Classic is denser; Premium fades into the flat panel toward the center.
    for i in 0..=STRIPS {
        let x = i as f32 / STRIPS as f32;
        let edge = (2. * x - 1.).abs();
        let intensity = if theme == Theme::Classic {
            23. * (0.5 + 0.5 * edge * edge) * (if footer { 0.85 } else { 1. })
        } else {
            24. * (edge * 1.15).powi(3).min(1.)
        };
        let color = Color32::from_rgba_unmultiplied(205, 153, 94, intensity as u8);
        for y in [0., 1.] {
            let pos = area.lerp_inside(egui::vec2(x, y));
            mesh.vertices.push(Vertex {
                pos,
                uv: ((pos - area.min) / step as f32).to_pos2(),
                color,
            });
        }
        if i != 0 {
            let n = i * 2;
            mesh.add_triangle(n - 2, n, n - 1);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    ui.painter().add(mesh);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_masks_are_reused_and_contain_transparent_and_inked_pixels() {
        let ctx = egui::Context::default();
        for step in [22, 39] {
            let image = mask(step);
            assert_eq!(image.size, [(step * SCALE) as usize; 2]);
            assert!(image.pixels.iter().any(|c| c.a() == 0));
            assert!(image.pixels.iter().any(|c| c.a() == 255));
            assert_eq!(tile(&ctx, step).id(), tile(&ctx, step).id());
        }
        assert_ne!(tile(&ctx, 22).id(), tile(&ctx, 39).id());
    }
}
