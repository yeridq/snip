//! Pixel helpers: PNG encoding, thumbnails, the freeform cut-out.

/// A small picture for the toast / gallery: top-down BGRA, premultiplied (opaque pictures are unchanged).
#[derive(Clone, Debug)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Encodes top-down BGRA (straight alpha) as PNG. `alpha` keeps transparency, otherwise RGB.
pub fn encode_png(bgra: &[u8], w: u32, h: u32, alpha: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(bgra.len() / 3);
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        let ch = if alpha { 4 } else { 3 };
        let mut data = Vec::with_capacity((w * h) as usize * ch);
        for px in bgra.chunks_exact(4) {
            data.push(px[2]);
            data.push(px[1]);
            data.push(px[0]);
            if alpha {
                data.push(px[3]);
            }
        }
        wr.write_image_data(&data).map_err(|e| e.to_string())?;
        wr.finish().map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Box-filter downscale so the picture fits in `max_w` × `max_h` (never upscales). Output is premultiplied.
pub fn thumbnail(bgra: &[u8], w: u32, h: u32, max_w: u32, max_h: u32) -> Thumb {
    let scale = (w as f64 / max_w as f64).max(h as f64 / max_h as f64).max(1.0);
    let ow = ((w as f64 / scale).round() as u32).max(1);
    let oh = ((h as f64 / scale).round() as u32).max(1);
    let mut out = vec![0u8; (ow * oh * 4) as usize];
    for oy in 0..oh {
        let y0 = (oy as f64 * scale) as u32;
        let y1 = (((oy + 1) as f64 * scale) as u32).clamp(y0 + 1, h);
        for ox in 0..ow {
            let x0 = (ox as f64 * scale) as u32;
            let x1 = (((ox + 1) as f64 * scale) as u32).clamp(x0 + 1, w);
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = ((y * w + x) * 4) as usize;
                    let a = bgra[p + 3] as u32;
                    acc[0] += bgra[p] as u32 * a / 255;
                    acc[1] += bgra[p + 1] as u32 * a / 255;
                    acc[2] += bgra[p + 2] as u32 * a / 255;
                    acc[3] += a;
                    n += 1;
                }
            }
            let o = ((oy * ow + ox) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n) as u8;
            }
        }
    }
    Thumb { width: ow, height: oh, bgra: out }
}

/// Makes everything outside the polygon transparent (soft edge from 4 sub-scanlines). Points are in the
/// picture's pixel coordinates.
pub fn apply_polygon(bgra: &mut [u8], w: u32, h: u32, poly: &[(f32, f32)]) {
    if poly.len() < 3 {
        return;
    }
    let mut cover = vec![0u8; w as usize];
    let mut xs: Vec<f32> = Vec::new();
    for y in 0..h {
        cover.iter_mut().for_each(|c| *c = 0);
        for sub in 0..4 {
            let sy = y as f32 + 0.125 + sub as f32 * 0.25;
            xs.clear();
            for i in 0..poly.len() {
                let (x0, y0) = poly[i];
                let (x1, y1) = poly[(i + 1) % poly.len()];
                if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                    xs.push(x0 + (sy - y0) / (y1 - y0) * (x1 - x0));
                }
            }
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            for pair in xs.chunks_exact(2) {
                let a = pair[0].max(0.0);
                let b = pair[1].min(w as f32);
                let mut x = a.round() as u32;
                while (x as f32) < b.round() && x < w {
                    cover[x as usize] += 1;
                    x += 1;
                }
            }
        }
        let row = (y * w * 4) as usize;
        for x in 0..w as usize {
            let a = &mut bgra[row + x * 4 + 3];
            *a = ((*a as u32) * cover[x] as u32 / 4) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_round_trip_header() {
        let px = vec![10, 20, 30, 255, 40, 50, 60, 255];
        let p = encode_png(&px, 2, 1, false).unwrap();
        assert_eq!(&p[1..4], b"PNG");
    }

    #[test]
    fn thumbnail_fits_the_box() {
        let px = vec![255u8; 400 * 100 * 4];
        let t = thumbnail(&px, 400, 100, 100, 100);
        assert_eq!((t.width, t.height), (100, 25));
        assert!(t.bgra.iter().all(|&v| v == 255));
    }

    #[test]
    fn polygon_masks_outside() {
        let mut px = vec![255u8; 10 * 10 * 4];
        apply_polygon(&mut px, 10, 10, &[(2.0, 2.0), (8.0, 2.0), (8.0, 8.0), (2.0, 8.0)]);
        let a = |x: u32, y: u32| px[((y * 10 + x) * 4 + 3) as usize];
        assert_eq!(a(0, 0), 0);
        assert_eq!(a(5, 5), 255);
        assert_eq!(a(9, 5), 0);
    }
}
