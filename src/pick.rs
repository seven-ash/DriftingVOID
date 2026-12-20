// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! What the mask selection tools work out from a picture of the canvas:
//! 자동 선택 (similar colour), 그랩컷 in a box or along a scissors outline, the
//! soft edge, and writing the result into a mask. No document here, so it all
//! runs on a worker (`work.rs`).

use crate::export::MaskMap;
use crate::raster::RasterLayer;
use crate::segment::{BG, FG, PR_BG, PR_FG};
use egui::{Pos2, Rect, pos2};
use std::sync::Arc;
use tiny_skia::Pixmap;

/// The edge settings of the tools (다듬기, 넓힘).
#[derive(Clone, Copy)]
pub struct Edge {
    pub grow: i32,
    pub refine: usize,
}

/// A selection worked out: how much each world pixel from `origin` on is in it.
pub struct Patch {
    origin: (i32, i32),
    w: usize,
    h: usize,
    vals: Vec<f32>,
    /// Hide it (else show it again).
    pub on: bool,
}

impl Patch {
    /// A hard 0/1 selection `hard` with a soft edge: a guided filter (guide
    /// `gi`: luminance) snaps it to the picture, then the edge band is
    /// narrowed so it does not spill over the boundary.
    fn new(origin: (i32, i32), (w, h): (usize, usize), gi: &[f32], mut hard: Vec<f32>, e: Edge, on: bool) -> Self {
        // grow or shrink the hard selection first (closes hairline gaps along edges)
        for _ in 0..e.grow.abs() {
            let src = hard.clone();
            for y in 0..h {
                for x in 0..w {
                    let mut v = src[y * w + x];
                    for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let n = src[ny as usize * w + nx as usize];
                        v = if e.grow > 0 { v.max(n) } else { v.min(n) };
                    }
                    hard[y * w + x] = v;
                }
            }
        }
        let vals = if e.refine == 0 {
            hard
        } else {
            guided_filter(gi, &hard, w, h, e.refine, 1e-3).into_iter().map(|v| ((v - 0.5) * 2.5 + 0.5).clamp(0.0, 1.0)).collect()
        };
        Self { origin, w, h, vals, on }
    }

    /// Writes it into a mask (`map`: a photo mask's pixels); the number of
    /// pixels it touched.
    pub fn write(&self, m: &mut RasterLayer, map: Option<MaskMap>) -> usize {
        if let Some(map) = map {
            return write_grid_mapped(m, map, self.origin, self.w, self.h, &self.vals, self.on);
        }
        let mut n = 0usize;
        for y in 0..self.h {
            for x in 0..self.w {
                let v = self.vals[y * self.w + x];
                if v < 0.02 {
                    continue;
                }
                let (wx, wy) = (self.origin.0 + x as i32, self.origin.1 + y as i32);
                let old = m.alpha_at_world(pos2(wx as f32 + 0.5, wy as f32 + 0.5)) as f32 / 255.0;
                let nv = if self.on { old.max(v) } else { old * (1.0 - v) };
                m.set_alpha_world(wx, wy, (nv * 255.0).round() as u8);
                n += 1;
            }
        }
        n
    }
}

/// The mask a patch goes into, as it was when the picture was taken.
pub struct Target {
    pub mask: u64,
    pub res: f32,
    pub pose: Option<[f32; 2]>,
    /// The layer it follows (a photo mask: whose pixels it has).
    pub anchor: Option<u64>,
    pub map: Option<MaskMap>,
    pub base: RasterLayer,
}

/// What became of the mask while its patch was worked out.
#[derive(Debug, PartialEq)]
pub enum Since {
    /// Nothing: the written copy takes its place.
    Same,
    /// Painted on: the patch is written again, over that.
    Painted,
    /// Moved, turned or of other pixels: the patch no longer fits.
    Moved,
}

impl Target {
    pub fn since(&self, l: &crate::doc::Layer) -> Since {
        let crate::doc::LayerKind::Raster(r) = &l.kind else { return Since::Moved };
        // (a photo mask's pixels are the photo's, wherever that went since)
        let turned = matches!((self.pose, l.mask_pose), (Some(a), Some(b)) if a != b);
        if l.mask_res != self.res || l.mask_anchor.map(|a| a.0) != self.anchor || r.offset != self.base.offset || (self.res == 1.0 && turned) {
            return Since::Moved;
        }
        let b = &self.base;
        let same = r.tiles.len() == b.tiles.len()
            && r.tiles.iter().all(|(k, t)| b.tiles.get(k).is_some_and(|o| Arc::ptr_eq(o, t)))
            && r.strokes.len() == b.strokes.len()
            && r.strokes.iter().zip(&b.strokes).all(|(x, y)| Arc::ptr_eq(x, y))
            && r.recs.len() == b.recs.len()
            && r.recs.iter().zip(&b.recs).all(|(x, y)| Arc::ptr_eq(x, y));
        if same { Since::Same } else { Since::Painted }
    }
}

fn luma(px: &[u8], i: usize) -> f32 {
    (0.299 * px[i] as f32 + 0.587 * px[i + 1] as f32 + 0.114 * px[i + 2] as f32) / 255.0
}

/// 자동 선택: in the picture `pm` of `reg`, the connected region of colours
/// within `tol` of the one at `w`.
pub fn similar(pm: &Pixmap, reg: Rect, w: Pos2, tol: f32, e: Edge, on: bool) -> Patch {
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let px = pm.data();
    let rgb = |x: i32, y: i32| {
        let i = ((y * pw + x) * 4) as usize;
        [px[i] as f32, px[i + 1] as f32, px[i + 2] as f32]
    };
    let sx = ((w.x - reg.min.x) as i32).clamp(0, pw - 1);
    let sy = ((w.y - reg.min.y) as i32).clamp(0, ph - 1);
    let seed = rgb(sx, sy);
    let mut hit = vec![false; (pw * ph) as usize];
    let mut stack = vec![(sx, sy)];
    hit[(sy * pw + sx) as usize] = true;
    let (mut x0, mut y0, mut x1, mut y1) = (sx, sy, sx, sy);
    while let Some((x, y)) = stack.pop() {
        for (nx, ny) in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
            if nx < 0 || ny < 0 || nx >= pw || ny >= ph {
                continue;
            }
            let j = (ny * pw + nx) as usize;
            if hit[j] {
                continue;
            }
            let c = rgb(nx, ny);
            let dd = ((c[0] - seed[0]).powi(2) + (c[1] - seed[1]).powi(2) + (c[2] - seed[2]).powi(2)).sqrt();
            if dd <= tol {
                hit[j] = true;
                stack.push((nx, ny));
                x0 = x0.min(nx);
                y0 = y0.min(ny);
                x1 = x1.max(nx);
                y1 = y1.max(ny);
            }
        }
    }
    // guided filter over the region's box (plus a margin), guide = luminance
    let r = (e.refine as i32 + e.grow.abs()).max(1);
    let (bx0, by0) = ((x0 - 2 * r).max(0), (y0 - 2 * r).max(0));
    let (bx1, by1) = ((x1 + 2 * r + 1).min(pw), (y1 + 2 * r + 1).min(ph));
    let (bw, bh) = ((bx1 - bx0) as usize, (by1 - by0) as usize);
    let mut gi = vec![0f32; bw * bh];
    let mut gp = vec![0f32; bw * bh];
    for y in 0..bh {
        for x in 0..bw {
            let j = (by0 as usize + y) * pw as usize + bx0 as usize + x;
            gi[y * bw + x] = luma(px, j * 4);
            gp[y * bw + x] = if hit[j] { 1.0 } else { 0.0 };
        }
    }
    Patch::new((reg.min.x as i32 + bx0, reg.min.y as i32 + by0), (bw, bh), &gi, gp, e, on)
}

/// A cut worked out on cells of `step` pixels, at full size with a soft edge.
fn from_cut(pm: &Pixmap, reg: Rect, labels: &[u8], (gw, gh, step): (usize, usize, usize), e: Edge, on: bool) -> Patch {
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let px = pm.data();
    let gi: Vec<f32> = (0..pw * ph).map(|i| luma(px, i * 4)).collect();
    let gp = (0..pw * ph).map(|i| upsample_fg(labels, gw, gh, step, i % pw, i / pw)).collect();
    Patch::new((reg.min.x as i32, reg.min.y as i32), (pw, ph), &gi, gp, e, on)
}

/// The cells a cut runs on: at most about 90k.
fn cells(pw: usize, ph: usize) -> (usize, usize, usize) {
    let step = (((pw * ph) as f64 / 90_000.0).sqrt().ceil() as usize).max(1);
    (pw.div_ceil(step), ph.div_ceil(step), step)
}

/// 그랩컷: what stands apart from its surroundings in `rect`, in the picture
/// `pm` of `reg` round it. `painted`: points that count as in it for certain.
pub fn cut_box(pm: &Pixmap, reg: Rect, rect: Rect, painted: impl Fn(Pos2) -> bool, e: Edge, on: bool) -> Patch {
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let px = pm.data();
    let (gw, gh, step) = cells(pw, ph);
    let mut img = vec![[0f64; 3]; gw * gh];
    let mut labels = vec![BG; gw * gh];
    for gy in 0..gh {
        for gx in 0..gw {
            let (mut acc, mut cnt) = ([0f64; 3], 0.0);
            for y in gy * step..((gy + 1) * step).min(ph) {
                for x in gx * step..((gx + 1) * step).min(pw) {
                    let i = (y * pw + x) * 4;
                    acc[0] += px[i] as f64;
                    acc[1] += px[i + 1] as f64;
                    acc[2] += px[i + 2] as f64;
                    cnt += 1.0;
                }
            }
            img[gy * gw + gx] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt];
            let wp = pos2(reg.min.x + ((gx * step) as f32 + step as f32 * 0.5), reg.min.y + ((gy * step) as f32 + step as f32 * 0.5));
            if rect.contains(wp) {
                let sure = painted(wp);
                labels[gy * gw + gx] = if sure { FG } else { PR_FG };
            }
        }
    }
    crate::segment::grabcut(&img, gw, gh, &mut labels, 4);
    from_cut(pm, reg, &labels, (gw, gh, step), e, on)
}

/// Pixels round an outline in the picture `cut_outline` takes.
pub const OUTLINE_PAD: i32 = 16;

/// 그랩컷 along a closed outline (`poly`, filled; its corner `OUTLINE_PAD`
/// pixels into the picture): deep inside is certain, a band along the outline
/// undecided, outside not.
pub fn cut_outline(pm: &Pixmap, reg: Rect, poly: &Pixmap, e: Edge, on: bool) -> Patch {
    const PAD: i32 = OUTLINE_PAD;
    const BAND: usize = 6;
    let (pw, ph) = (pm.width() as usize, pm.height() as usize);
    let px = pm.data();
    let (qw, qh) = (poly.width() as i32, poly.height() as i32);
    let pd = poly.data();
    let mut inside = vec![false; pw * ph];
    for y in 0..ph {
        for x in 0..pw {
            let (qx, qy) = (x as i32 - PAD, y as i32 - PAD);
            if qx >= 0 && qy >= 0 && qx < qw && qy < qh {
                inside[y * pw + x] = pd[((qy * qw + qx) * 4 + 3) as usize] > 127;
            }
        }
    }
    // erode / dilate by BAND for the certain core and the outer limit
    let morph = |src: &Vec<bool>, grow: bool| {
        let mut cur = src.clone();
        for _ in 0..BAND {
            let prev = cur.clone();
            for y in 0..ph {
                for x in 0..pw {
                    let mut v = prev[y * pw + x];
                    for (dx, dy) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        let n = nx >= 0 && ny >= 0 && (nx as usize) < pw && (ny as usize) < ph && prev[ny as usize * pw + nx as usize];
                        v = if grow { v || n } else { v && n };
                    }
                    cur[y * pw + x] = v;
                }
            }
        }
        cur
    };
    let core = morph(&inside, false);
    let outer = morph(&inside, true);
    let (gw, gh, step) = cells(pw, ph);
    let mut img = vec![[0f64; 3]; gw * gh];
    let mut labels = vec![BG; gw * gh];
    for gy in 0..gh {
        for gx in 0..gw {
            let (cx, cy) = ((gx * step + step / 2).min(pw - 1), (gy * step + step / 2).min(ph - 1));
            let i = (cy * pw + cx) * 4;
            img[gy * gw + gx] = [px[i] as f64, px[i + 1] as f64, px[i + 2] as f64];
            let j = cy * pw + cx;
            labels[gy * gw + gx] = if core[j] { FG } else if inside[j] { PR_FG } else if outer[j] { PR_BG } else { BG };
        }
    }
    crate::segment::grabcut(&img, gw, gh, &mut labels, 4);
    from_cut(pm, reg, &labels, (gw, gh, step), e, on)
}

/// Values on a grid of canvas pixels (`origin`, `bw`×`bh`) written into a
/// photo mask through its map: each of its pixels takes the grid's value
/// where it lies (bilinear).
fn write_grid_mapped(m: &mut RasterLayer, map: MaskMap, origin: (i32, i32), bw: usize, bh: usize, vals: &[f32], on: bool) -> usize {
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    let corners = [pos2(ox, oy), pos2(ox + bw as f32, oy), pos2(ox + bw as f32, oy + bh as f32), pos2(ox, oy + bh as f32)].map(|p| map.inv(p));
    let b = Rect::from_points(&corners);
    let at = |x: i32, y: i32| vals[(y.clamp(0, bh as i32 - 1) as usize) * bw + x.clamp(0, bw as i32 - 1) as usize];
    let mut n = 0;
    for my in b.min.y.floor() as i32..b.max.y.ceil() as i32 {
        for mx in b.min.x.floor() as i32..b.max.x.ceil() as i32 {
            let w = map.fwd(pos2(mx as f32 + 0.5, my as f32 + 0.5));
            let (gx, gy) = (w.x - ox - 0.5, w.y - oy - 0.5);
            if gx < -0.5 || gy < -0.5 || gx > bw as f32 - 0.5 || gy > bh as f32 - 0.5 {
                continue;
            }
            let (x0, y0) = (gx.floor() as i32, gy.floor() as i32);
            let (fx, fy) = (gx - x0 as f32, gy - y0 as f32);
            let v = (at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx) * (1.0 - fy) + (at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx) * fy;
            if v < 0.02 {
                continue;
            }
            let old = m.alpha_at_world(pos2(mx as f32 + 0.5, my as f32 + 0.5)) as f32 / 255.0;
            let nv = if on { old.max(v) } else { old * (1.0 - v) };
            m.set_alpha_world(mx, my, (nv * 255.0).round() as u8);
            n += 1;
        }
    }
    n
}

/// A low-res GrabCut result read back at full resolution: bilinear between cell
/// centres (so the edge is a smooth line, not cell steps).
fn upsample_fg(labels: &[u8], gw: usize, gh: usize, step: usize, x: usize, y: usize) -> f32 {
    let fg = |gx: usize, gy: usize| {
        let l = labels[gy.min(gh - 1) * gw + gx.min(gw - 1)];
        if l == FG || l == PR_FG { 1.0 } else { 0.0 }
    };
    if step == 1 {
        return fg(x, y);
    }
    let fx = ((x as f32 + 0.5) / step as f32 - 0.5).max(0.0);
    let fy = ((y as f32 + 0.5) / step as f32 - 0.5).max(0.0);
    let (x0, y0) = (fx as usize, fy as usize);
    let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
    let top = fg(x0, y0) * (1.0 - tx) + fg(x0 + 1, y0) * tx;
    let bot = fg(x0, y0 + 1) * (1.0 - tx) + fg(x0 + 1, y0 + 1) * tx;
    // back to a crisp 0/1 along the smooth iso-line; the guided filter softens it
    if top * (1.0 - ty) + bot * ty >= 0.5 { 1.0 } else { 0.0 }
}

/// Box mean with radius `r` (clamped at the borders), via an integral image.
fn box_mean(v: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut ii = vec![0f64; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut row = 0f64;
        for x in 0..w {
            row += v[y * w + x] as f64;
            ii[(y + 1) * (w + 1) + x + 1] = ii[y * (w + 1) + x + 1] + row;
        }
    }
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        let (ya, yb) = (y.saturating_sub(r), (y + r + 1).min(h));
        for x in 0..w {
            let (xa, xb) = (x.saturating_sub(r), (x + r + 1).min(w));
            let s = ii[yb * (w + 1) + xb] - ii[ya * (w + 1) + xb] - ii[yb * (w + 1) + xa] + ii[ya * (w + 1) + xa];
            out[y * w + x] = (s / ((yb - ya) * (xb - xa)) as f64) as f32;
        }
    }
    out
}

/// Guided filter (He et al. 2010): `p` filtered with edges taken from guide `i`.
pub fn guided_filter(i: &[f32], p: &[f32], w: usize, h: usize, r: usize, eps: f32) -> Vec<f32> {
    let mi = box_mean(i, w, h, r);
    let mp = box_mean(p, w, h, r);
    let ii: Vec<f32> = i.iter().map(|v| v * v).collect();
    let ip: Vec<f32> = i.iter().zip(p).map(|(a, b)| a * b).collect();
    let mii = box_mean(&ii, w, h, r);
    let mip = box_mean(&ip, w, h, r);
    let mut a = vec![0f32; w * h];
    let mut b = vec![0f32; w * h];
    for k in 0..w * h {
        let var = mii[k] - mi[k] * mi[k];
        let cov = mip[k] - mi[k] * mp[k];
        a[k] = cov / (var + eps);
        b[k] = mp[k] - a[k] * mi[k];
    }
    let ma = box_mean(&a, w, h, r);
    let mb = box_mean(&b, w, h, r);
    (0..w * h).map(|k| ma[k] * i[k] + mb[k]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Document, LayerKind};

    /// A white square (20..60) on black, 100 pixels a side, at (1000, 500).
    fn picture() -> (Pixmap, Rect) {
        let mut pm = Pixmap::new(100, 100).unwrap();
        for (i, p) in pm.data_mut().chunks_exact_mut(4).enumerate() {
            let v = if (20..60).contains(&(i % 100)) && (20..60).contains(&(i / 100)) { 255 } else { 0 };
            p.copy_from_slice(&[v, v, v, 255]);
        }
        (pm, Rect::from_min_size(pos2(1000.0, 500.0), egui::vec2(100.0, 100.0)))
    }

    const HARD: Edge = Edge { grow: 0, refine: 0 };

    fn shape(m: &RasterLayer) -> [bool; 4] {
        [(1020.5, 520.5), (1059.5, 559.5), (1018.5, 530.5), (1061.5, 530.5)].map(|(x, y)| m.alpha_at_world(pos2(x, y)) > 127)
    }

    #[test]
    fn tools_find_the_square() {
        let (pm, reg) = picture();
        let mut m = RasterLayer::default();
        assert_eq!(similar(&pm, reg, pos2(1040.0, 540.0), 30.0, HARD, true).write(&mut m, None), 1600);
        assert_eq!(shape(&m), [true, true, false, false]);
        // and shows it again
        similar(&pm, reg, pos2(1040.0, 540.0), 30.0, HARD, false).write(&mut m, None);
        assert_eq!(shape(&m), [false; 4]);
        // grown by three
        similar(&pm, reg, pos2(1040.0, 540.0), 30.0, Edge { grow: 3, refine: 0 }, true).write(&mut m, None);
        assert_eq!(shape(&m), [true; 4]);
        let mut m = RasterLayer::default();
        cut_box(&pm, reg, Rect::from_min_max(pos2(1010.0, 510.0), pos2(1070.0, 570.0)), |_| false, HARD, true).write(&mut m, None);
        assert_eq!(shape(&m), [true, true, false, false]);
    }

    #[test]
    fn a_mask_changed_meanwhile_is_noticed() {
        let mut d = Document::default();
        let id = d.insert("m".into(), LayerKind::Raster(RasterLayer::default()), None);
        let raster = |d: &mut Document, f: &dyn Fn(&mut RasterLayer)| {
            let Some(LayerKind::Raster(r)) = d.get_mut(id).map(|l| &mut l.kind) else { unreachable!() };
            f(r);
        };
        raster(&mut d, &|r| r.fill_rect(Rect::from_min_size(Pos2::ZERO, egui::vec2(9.0, 9.0)), true));
        let target = |d: &Document| {
            let l = d.get(id).unwrap();
            let LayerKind::Raster(r) = &l.kind else { unreachable!() };
            Target { mask: id, res: l.mask_res, pose: l.mask_pose, anchor: l.mask_anchor.map(|a| a.0), map: None, base: r.clone() }
        };
        let t = target(&d);
        assert_eq!(t.since(d.get(id).unwrap()), Since::Same);
        raster(&mut d, &|r| r.set_alpha_world(3, 3, 9));
        assert_eq!(t.since(d.get(id).unwrap()), Since::Painted);
        // one stroke taken away and another drawn: as many as before
        let stroke = |x: f32| Arc::new(crate::brush::BStroke::new(vec![[x, 0.0, 1.0], [x + 5.0, 0.0, 1.0]], crate::raster::BrushParams { color: egui::Color32::WHITE, radius: 1.0, opacity: 1.0, hardness: 1.0, pressure_size: false, pressure_opacity: false, erase: false }));
        raster(&mut d, &|r| r.strokes.push(stroke(0.0)));
        let t = target(&d);
        raster(&mut d, &|r| r.strokes[0] = stroke(50.0));
        assert_eq!(t.since(d.get(id).unwrap()), Since::Painted);
        let t = target(&d);
        raster(&mut d, &|r| r.offset.x += 5.0);
        assert_eq!(t.since(d.get(id).unwrap()), Since::Moved);
        // a photo mask goes with its photo: its own pixels are what counts
        d.get_mut(id).unwrap().mask_res = 2.0;
        let t = target(&d);
        d.get_mut(id).unwrap().mask_pose = Some([1.0, 1.0]);
        assert_eq!(t.since(d.get(id).unwrap()), Since::Same);
        // set to follow another photo
        d.get_mut(id).unwrap().mask_anchor = Some((77, [0.0, 0.0]));
        assert_eq!(t.since(d.get(id).unwrap()), Since::Moved);
        d.get_mut(id).unwrap().mask_anchor = None;
        d.get_mut(id).unwrap().mask_res = 1.0;
        assert_eq!(t.since(d.get(id).unwrap()), Since::Moved);
    }
}
