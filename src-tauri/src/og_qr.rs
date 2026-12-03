use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, DynamicImage, ImageBuffer, Rgba, RgbaImage,
};
use qrcode::{Color, EcLevel, QrCode};
use std::io::Cursor;
use std::sync::Mutex;

const BASE_OG_PNG: &[u8] = include_bytes!("../../public/vant-tunnel-og-base.png");
const VANT_LOGO_PNG: &[u8] = include_bytes!("../../public/Vant_logo-icon.png");

const QR_OUT_SIZE: u32 = 384;
const QR_OFFSET_X: i64 = 771;
const QR_OFFSET_Y: i64 = 125;

struct CachedOg {
    url: String,
    jpeg: Option<Vec<u8>>,
    png: Option<Vec<u8>>,
}

lazy_static::lazy_static! {
    static ref OG_CACHE: Mutex<Option<CachedOg>> = Mutex::new(None);
}

#[inline]
fn is_finder_module(r: usize, c: usize, n: usize) -> bool {
    (r <= 7 && c <= 7) || (r <= 7 && c >= n - 8) || (r >= n - 8 && c <= 7)
}

#[inline]
fn point_in_triangle(
    px: f32,
    py: f32,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    cx: f32,
    cy: f32,
) -> bool {
    let sign = |x1: f32, y1: f32, x2: f32, y2: f32, x3: f32, y3: f32| -> f32 {
        (x1 - x3) * (y2 - y3) - (x2 - x3) * (y1 - y3)
    };
    let d1 = sign(px, py, ax, ay, bx, by);
    let d2 = sign(px, py, bx, by, cx, cy);
    let d3 = sign(px, py, cx, cy, ax, ay);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

#[inline]
fn qr_ink_color(x: f32, y: f32, size: f32) -> Rgba<u8> {
    let cx = size * 0.5;
    let cy = size * 0.48;
    let max_r = size * 0.68;
    let dist = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / max_r;
    if dist < 0.55 {
        let t = dist / 0.55;
        Rgba([
            lerp_u8(0x43, 0x1E, t),
            lerp_u8(0x18, 0x11, t),
            lerp_u8(0x8E, 0x3A, t),
            255,
        ])
    } else {
        let t = ((dist - 0.55) / 0.45).min(1.0);
        Rgba([
            lerp_u8(0x1E, 0x11, t),
            lerp_u8(0x11, 0x0E, t),
            lerp_u8(0x3A, 0x1C, t),
            255,
        ])
    }
}

#[inline]
fn finder_core_color(x: f32, y: f32, fx: f32, fy: f32, fsize: f32) -> Rgba<u8> {
    let t = (((x - fx) + (y - fy)) / (2.0 * fsize)).clamp(0.0, 1.0);
    Rgba([
        lerp_u8(0x2E, 0x5B, t),
        lerp_u8(0x10, 0x21, t),
        lerp_u8(0x65, 0xB6, t),
        255,
    ])
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    let out_dist = qx.max(0.0).hypot(qy.max(0.0));
    let in_dist = qx.max(qy).min(0.0);
    out_dist + in_dist - r
}

#[inline]
fn blend_pixel(dst: &mut Rgba<u8>, src: Rgba<u8>, coverage: f32) {
    let a = (src[3] as f32 / 255.0) * coverage.clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let inv = 1.0 - a;
    dst[0] = (src[0] as f32 * a + dst[0] as f32 * inv).round() as u8;
    dst[1] = (src[1] as f32 * a + dst[1] as f32 * inv).round() as u8;
    dst[2] = (src[2] as f32 * a + dst[2] as f32 * inv).round() as u8;
    dst[3] = 255;
}

fn draw_rounded_box_aa(
    img: &mut RgbaImage,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    r: f32,
    color_fn: impl Fn(f32, f32) -> Rgba<u8>,
) {
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let r = r.min(hx).min(hy);

    let min_x = (x0.floor() as i32 - 1).max(0) as u32;
    let min_y = (y0.floor() as i32 - 1).max(0) as u32;
    let max_x = ((x0 + w).ceil() as u32 + 1).min(img.width());
    let max_y = ((y0 + h).ceil() as u32 + 1).min(img.height());

    for py in min_y..max_y {
        for px in min_x..max_x {
            let d = sd_rounded_box(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hx, hy, r);
            if d < 0.65 {
                let cov = (0.65 - d).clamp(0.0, 1.0);
                let col = color_fn(px as f32 + 0.5, py as f32 + 0.5);
                blend_pixel(img.get_pixel_mut(px, py), col, cov);
            }
        }
    }
}

fn draw_finder_ring_aa(img: &mut RgbaImage, fx: f32, fy: f32, cell: f32) {
    let fsize = 7.0 * cell;
    let cx = fx + fsize * 0.5;
    let cy = fy + fsize * 0.5;
    let outer_h = fsize * 0.5;
    let inner_h = outer_h - cell;
    let outer_r = (cell * 0.85).min(outer_h);
    let inner_r = (cell * 0.35).min(inner_h);

    let min_x = (fx.floor() as i32 - 1).max(0) as u32;
    let min_y = (fy.floor() as i32 - 1).max(0) as u32;
    let max_x = ((fx + fsize).ceil() as u32 + 1).min(img.width());
    let max_y = ((fy + fsize).ceil() as u32 + 1).min(img.height());
    let ring_col = Rgba([0x11, 0x0E, 0x1C, 255]);

    for py in min_y..max_y {
        for px in min_x..max_x {
            let x = px as f32 + 0.5;
            let y = py as f32 + 0.5;
            let d_out = sd_rounded_box(x, y, cx, cy, outer_h, outer_h, outer_r);
            let d_in = sd_rounded_box(x, y, cx, cy, inner_h, inner_h, inner_r);
            let d = d_out.max(-d_in);
            if d < 0.65 {
                let cov = (0.65 - d).clamp(0.0, 1.0);
                blend_pixel(img.get_pixel_mut(px, py), ring_col, cov);
            }
        }
    }
}

fn render_qr_only(target_url: &str) -> Result<RgbaImage, String> {
    let code = QrCode::with_error_correction_level(target_url.as_bytes(), EcLevel::H)
        .map_err(|e| format!("QR encode failed: {}", e))?;
    let n = code.width();
    let size = QR_OUT_SIZE as f32;
    let cell = size / n as f32;

    let pearl = Rgba([0xF8, 0xF7, 0xFC, 255]);
    let mut qr_img: RgbaImage = ImageBuffer::from_pixel(QR_OUT_SIZE, QR_OUT_SIZE, pearl);

    // Center Vant triangle mask (~29% width)
    let logo_w = size * 0.29;
    let cx = size * 0.5;
    let cy = size * 0.5 + size * 0.015;
    let scale = logo_w / 512.0;
    let tx = cx - 256.0 * scale;
    let ty = cy - 256.0 * scale;

    let tri_cx = 256.0_f32;
    let tri_cy = 182.67_f32;
    let expand = 1.12_f32;
    let p0 = (
        tx + (tri_cx + (36.0 - tri_cx) * expand) * scale,
        ty + (tri_cy + (36.0 - tri_cy) * expand) * scale,
    );
    let p1 = (
        tx + (tri_cx + (476.0 - tri_cx) * expand) * scale,
        ty + (tri_cy + (36.0 - tri_cy) * expand) * scale,
    );
    let p2 = (
        tx + (tri_cx + (256.0 - tri_cx) * expand) * scale,
        ty + (tri_cy + (476.0 - tri_cy) * expand) * scale,
    );

    let is_active = |r: isize, c: isize| -> bool {
        if r < 0 || c < 0 || r >= n as isize || c >= n as isize {
            return false;
        }
        let ru = r as usize;
        let cu = c as usize;
        if code[(cu, ru)] != Color::Dark {
            return false;
        }
        if is_finder_module(ru, cu, n) {
            return false;
        }
        let mx = (cu as f32 + 0.5) * cell;
        let my = (ru as f32 + 0.5) * cell;
        !point_in_triangle(mx, my, p0.0, p0.1, p1.0, p1.1, p2.0, p2.1)
    };

    // Draw connected squircle-ribbon data modules directly at 384x384 with SDF AA
    let dot_r = cell * 0.44;
    for r in 0..n {
        for c in 0..n {
            let ri = r as isize;
            let ci = c as isize;
            if !is_active(ri, ci) {
                continue;
            }
            let x = (c as f32 + 0.5) * cell;
            let y = (r as f32 + 0.5) * cell;

            let right = is_active(ri, ci + 1);
            let down = is_active(ri + 1, ci);
            let left = is_active(ri, ci - 1);
            let up = is_active(ri - 1, ci);

            if !(right || left || down || up) {
                let rad = dot_r * 0.92;
                draw_rounded_box_aa(
                    &mut qr_img,
                    x - rad,
                    y - rad,
                    rad * 2.0,
                    rad * 2.0,
                    rad,
                    |px, py| qr_ink_color(px, py, size),
                );
            } else {
                draw_rounded_box_aa(
                    &mut qr_img,
                    x - dot_r,
                    y - dot_r,
                    dot_r * 2.0,
                    dot_r * 2.0,
                    dot_r * 0.72,
                    |px, py| qr_ink_color(px, py, size),
                );
                if right {
                    draw_rounded_box_aa(
                        &mut qr_img,
                        x,
                        y - dot_r,
                        cell,
                        dot_r * 2.0,
                        0.0,
                        |px, py| qr_ink_color(px, py, size),
                    );
                }
                if down {
                    draw_rounded_box_aa(
                        &mut qr_img,
                        x - dot_r,
                        y,
                        dot_r * 2.0,
                        cell,
                        0.0,
                        |px, py| qr_ink_color(px, py, size),
                    );
                }
            }
        }
    }

    // Draw 3 architectural finder patterns
    let origins = [(0usize, 0usize), (0, n - 7), (n - 7, 0)];
    for (fr, fc) in origins {
        let fx = fc as f32 * cell;
        let fy = fr as f32 * cell;
        draw_finder_ring_aa(&mut qr_img, fx, fy, cell);

        let inner_x = fx + 2.0 * cell;
        let inner_y = fy + 2.0 * cell;
        let inner_size = 3.0 * cell;
        draw_rounded_box_aa(
            &mut qr_img,
            inner_x,
            inner_y,
            inner_size,
            inner_size,
            cell * 0.52,
            |px, py| finder_core_color(px, py, inner_x, inner_y, inner_size),
        );
    }

    // Overlay Vant logo in the center of the 384x384 QR
    let logo_img = image::load_from_memory(VANT_LOGO_PNG)
        .map_err(|e| format!("Failed to decode embedded logo: {}", e))?
        .to_rgba8();
    let logo_target = (QR_OUT_SIZE as f32 * 0.29).round() as u32;
    let logo_resized = image::imageops::resize(&logo_img, logo_target, logo_target, FilterType::Triangle);
    let lx = ((QR_OUT_SIZE - logo_target) as f32 * 0.5).round() as i64;
    let ly = ((QR_OUT_SIZE - logo_target) as f32 * 0.5 + QR_OUT_SIZE as f32 * 0.015).round() as i64;
    image::imageops::overlay(&mut qr_img, &logo_resized, lx, ly);

    Ok(qr_img)
}

/// Render a standalone 432x432 pearl-padded Visual QR PNG for in-app display.
pub fn render_qr_card_png(target_url: &str) -> Result<Vec<u8>, String> {
    let qr_img = render_qr_only(target_url)?;
    let pad = 24u32;
    let total = QR_OUT_SIZE + pad * 2;
    let pearl = Rgba([0xF8, 0xF7, 0xFC, 255]);
    let mut card: RgbaImage = ImageBuffer::from_pixel(total, total, pearl);
    image::imageops::overlay(&mut card, &qr_img, pad as i64, pad as i64);

    let rgb_card = DynamicImage::ImageRgba8(card).into_rgb8();
    let mut png_bytes = Vec::with_capacity(64 * 1024);
    let mut cursor = Cursor::new(&mut png_bytes);
    DynamicImage::ImageRgb8(rgb_card)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode QR card PNG: {}", e))?;
    Ok(png_bytes)
}

fn render_composite_rgb(target_url: &str) -> Result<DynamicImage, String> {
    let qr_img = render_qr_only(target_url)?;

    // Composite onto 1280x640 tunnel base image
    let mut base = image::load_from_memory(BASE_OG_PNG)
        .map_err(|e| format!("Failed to decode tunnel OG base: {}", e))?
        .to_rgba8();
    image::imageops::overlay(&mut base, &qr_img, QR_OFFSET_X, QR_OFFSET_Y);

    Ok(DynamicImage::ImageRgba8(base).into_rgb8().into())
}

fn get_or_render(target_url: &str, want_jpeg: bool) -> Result<Vec<u8>, String> {
    if let Ok(guard) = OG_CACHE.lock() {
        if let Some(ref cached) = *guard {
            if cached.url == target_url {
                if want_jpeg {
                    if let Some(ref j) = cached.jpeg {
                        return Ok(j.clone());
                    }
                } else if let Some(ref p) = cached.png {
                    return Ok(p.clone());
                }
            }
        }
    }

    let rgb_img = render_composite_rgb(target_url)?;
    let encoded = if want_jpeg {
        let rgb = rgb_img.to_rgb8();
        let mut jpeg_bytes = Vec::with_capacity(96 * 1024);
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_bytes, 90);
        encoder
            .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("Failed to encode OG JPEG: {}", e))?;
        jpeg_bytes
    } else {
        let mut png_bytes = Vec::with_capacity(256 * 1024);
        let mut cursor = Cursor::new(&mut png_bytes);
        rgb_img
            .write_to(&mut cursor, image::ImageFormat::Png)
            .map_err(|e| format!("Failed to encode OG PNG: {}", e))?;
        png_bytes
    };

    if let Ok(mut guard) = OG_CACHE.lock() {
        let mut entry = match guard.take() {
            Some(c) if c.url == target_url => c,
            _ => CachedOg {
                url: target_url.to_string(),
                jpeg: None,
                png: None,
            },
        };
        if want_jpeg {
            entry.jpeg = Some(encoded.clone());
        } else {
            entry.png = Some(encoded.clone());
        }
        *guard = Some(entry);
    }

    Ok(encoded)
}

/// Render a compact (<200 KB) 1280x640 Visual QR OG JPEG for WhatsApp, Telegram, Discord, and Slack.
pub fn render_tunnel_og_jpeg(target_url: &str) -> Result<Vec<u8>, String> {
    get_or_render(target_url, true)
}

/// Render a 1280x640 Visual QR OG PNG for the given Cloudflare tunnel URL.
pub fn render_tunnel_og_png(target_url: &str) -> Result<Vec<u8>, String> {
    get_or_render(target_url, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_1280x640_tunnel_og_png() {
        let url = "https://tubes-tourism-conservative-mile.trycloudflare.com/?token=e06f53fac9cc9a0fa80ed1c1f63d28fdd3eac9c1e5b62a66d73dc79e30559db3";
        let jpeg = render_tunnel_og_jpeg(url).expect("render_tunnel_og_jpeg should succeed");
        assert!(jpeg.len() < 300_000, "JPEG must stay under WhatsApp 300KB limit, got {}", jpeg.len());
        let img = image::load_from_memory(&jpeg).expect("valid JPEG bytes");
        assert_eq!(img.width(), 1280);
        assert_eq!(img.height(), 640);
        std::fs::write("/tmp/vant_tunnel_og_test.jpg", &jpeg).expect("write test JPEG");
    }
}
