//! Exact vector rendering of Mi HyperConnect Lite's `logo.svg` brand icon
//! (rounded blue gradient square + white bidirectional arrows, zero copyrighted assets).

fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len2 = abx * abx + aby * aby;
    let t = if len2 > 0.0 {
        (((px - ax) * abx + (py - ay) * aby) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + abx * t;
    let cy = ay + aby * t;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

/// Renders the exact 128x128 viewBox from `docs/images/logo.svg` at any square size.
pub fn build_brand_rgba(size: u32) -> (Vec<u8>, u32, u32) {
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let scale = 128.0 / size as f32;
    let half = 58.0_f32;
    let r = 30.0_f32;
    let stroke_half = 4.6_f32;

    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5) * scale;
            let py = (y as f32 + 0.5) * scale;

            // Rounded rect centered at (64, 64), width/height 116, rx 30
            let qx = (px - 64.0).abs() - (half - r);
            let qy = (py - 64.0).abs() - (half - r);
            let sdf_bg =
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            let bg_alpha = (0.8 - sdf_bg / scale).clamp(0.0, 1.0);
            if bg_alpha <= 0.0 {
                continue;
            }

            // Linear gradient #3B82F6 (59,130,246) -> #2563EB (37,99,235)
            let t = ((px + py - 12.0) / 232.0).clamp(0.0, 1.0);
            let mut cr = 59.0 + (37.0 - 59.0) * t;
            let mut cg = 130.0 + (99.0 - 130.0) * t;
            let mut cb = 246.0 + (235.0 - 246.0) * t;

            // Top glossy overlay matching logo.svg
            if py < 66.0 {
                let g = (1.0 - ((py - 6.0) / 60.0)).clamp(0.0, 1.0) * 0.22;
                cr = cr + (255.0 - cr) * g;
                cg = cg + (255.0 - cg) * g;
                cb = cb + (255.0 - cb) * g;
            }

            // White bidirectional arrows:
            // Upper: M34 50 H90 L74 34
            // Lower: M94 78 H38 L54 94
            let d1 = dist_to_segment(px, py, 34.0, 50.0, 90.0, 50.0);
            let d2 = dist_to_segment(px, py, 90.0, 50.0, 74.0, 34.0);
            let d3 = dist_to_segment(px, py, 94.0, 78.0, 38.0, 78.0);
            let d4 = dist_to_segment(px, py, 38.0, 78.0, 54.0, 94.0);
            let d_arrow = d1.min(d2).min(d3).min(d4) - stroke_half;
            let arrow_alpha = (0.8 - d_arrow / scale).clamp(0.0, 1.0);

            cr = cr + (255.0 - cr) * arrow_alpha;
            cg = cg + (255.0 - cg) * arrow_alpha;
            cb = cb + (255.0 - cb) * arrow_alpha;

            let idx = ((y * size + x) * 4) as usize;
            rgba[idx] = cr.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = cg.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = cb.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round() as u8;
        }
    }

    (rgba, size, size)
}
