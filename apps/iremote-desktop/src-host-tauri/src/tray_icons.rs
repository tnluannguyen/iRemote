use serde::{Deserialize, Serialize};
use tauri::image::Image;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayStatus {
    Connected,
    Paused,
    Idle,
}

fn clamp(v: f32, lo: f32, hi: f32) -> f32 {
    v.max(lo).min(hi)
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn sdf_rounded_rect(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = px.abs() - half_w + r;
    let qy = py.abs() - half_h + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn sdf_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let denom = bax * bax + bay * bay;
    let h = if denom > 0.0 {
        clamp((pax * bax + pay * bay) / denom, 0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

/// Render bespoke 32x32 anti-aliased RGBA System Tray icon for iShine
/// with 3 unmistakable status states: Connected (Emerald), Paused (Amber + pause bars), Idle (Slate).
pub fn render_tray_icon(status: TrayStatus) -> Image<'static> {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    let (bg_rgb, rim_rgb, glyph_rgb) = match status {
        TrayStatus::Connected => ((13.0, 23.0, 20.0), (16.0, 196.0, 100.0), (34.0, 224.0, 122.0)),
        TrayStatus::Paused => ((26.0, 20.0, 10.0), (245.0, 158.0, 11.0), (251.0, 191.0, 36.0)),
        TrayStatus::Idle => ((20.0, 22.0, 30.0), (100.0, 116.0, 139.0), (148.0, 163.0, 184.0)),
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            let nx = (x as f32 + 0.5) / SIZE as f32 - 0.5;
            let ny = (y as f32 + 0.5) / SIZE as f32 - 0.5;

            let d_box = sdf_rounded_rect(nx, ny, 0.44, 0.44, 0.13);
            let alpha_box = clamp(0.5 - d_box * SIZE as f32, 0.0, 1.0);

            let mut r = bg_rgb.0;
            let mut g = bg_rgb.1;
            let mut b = bg_rgb.2;
            let mut a = alpha_box;

            if alpha_box > 0.0 {
                let rim = clamp(1.0 - (d_box + 0.03).abs() * SIZE as f32 * 0.55, 0.0, 1.0);
                r = mix(r, rim_rgb.0, rim * 0.9);
                g = mix(g, rim_rgb.1, rim * 0.9);
                b = mix(b, rim_rgb.2, rim * 0.9);

                let d_glyph = {
                    let d_bar = sdf_segment(nx, ny, -0.20, -0.15, -0.20, 0.15) - 0.048;
                    let d_c1a = sdf_segment(nx, ny, -0.05, -0.16, 0.10, 0.0) - 0.044;
                    let d_c1b = sdf_segment(nx, ny, 0.10, 0.0, -0.05, 0.16) - 0.044;
                    let d_c2a = sdf_segment(nx, ny, 0.09, -0.12, 0.21, 0.0) - 0.036;
                    let d_c2b = sdf_segment(nx, ny, 0.21, 0.0, 0.09, 0.12) - 0.036;
                    d_bar.min(d_c1a).min(d_c1b).min(d_c2a).min(d_c2b)
                };

                let ga = clamp(0.5 - d_glyph * SIZE as f32, 0.0, 1.0);
                r = mix(r, glyph_rgb.0, ga);
                g = mix(g, glyph_rgb.1, ga);
                b = mix(b, glyph_rgb.2, ga);
            }

            match status {
                TrayStatus::Connected => {
                    let dist = (nx - 0.30).hypot(ny - 0.30);
                    let ring_a = clamp(0.5 - (dist - 0.175) * SIZE as f32, 0.0, 1.0);
                    let dot_a = clamp(0.5 - (dist - 0.13) * SIZE as f32, 0.0, 1.0);
                    if ring_a > 0.0 {
                        r = mix(r, 11.0, ring_a);
                        g = mix(g, 12.0, ring_a);
                        b = mix(b, 18.0, ring_a);
                        a = a.max(ring_a);
                    }
                    if dot_a > 0.0 {
                        r = mix(r, 16.0, dot_a);
                        g = mix(g, 212.0, dot_a);
                        b = mix(b, 110.0, dot_a);
                        a = a.max(dot_a);
                    }
                }
                TrayStatus::Paused => {
                    let dist = (nx - 0.28).hypot(ny - 0.28);
                    let ring_a = clamp(0.5 - (dist - 0.21) * SIZE as f32, 0.0, 1.0);
                    let dot_a = clamp(0.5 - (dist - 0.17) * SIZE as f32, 0.0, 1.0);
                    if ring_a > 0.0 {
                        r = mix(r, 11.0, ring_a);
                        g = mix(g, 12.0, ring_a);
                        b = mix(b, 18.0, ring_a);
                        a = a.max(ring_a);
                    }
                    if dot_a > 0.0 {
                        r = mix(r, 245.0, dot_a);
                        g = mix(g, 158.0, dot_a);
                        b = mix(b, 11.0, dot_a);
                        a = a.max(dot_a);
                        let p1 = sdf_segment(nx, ny, 0.23, 0.20, 0.23, 0.36) - 0.025;
                        let p2 = sdf_segment(nx, ny, 0.33, 0.20, 0.33, 0.36) - 0.025;
                        let pa = clamp(0.5 - p1.min(p2) * SIZE as f32, 0.0, 1.0);
                        r = mix(r, 16.0, pa);
                        g = mix(g, 14.0, pa);
                        b = mix(b, 12.0, pa);
                    }
                }
                TrayStatus::Idle => {}
            }

            let idx = (y * SIZE + x) * 4;
            rgba[idx] = clamp(r, 0.0, 255.0) as u8;
            rgba[idx + 1] = clamp(g, 0.0, 255.0) as u8;
            rgba[idx + 2] = clamp(b, 0.0, 255.0) as u8;
            rgba[idx + 3] = clamp(a * 255.0, 0.0, 255.0) as u8;
        }
    }

    Image::new_owned(rgba, SIZE as u32, SIZE as u32)
}
