// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! 3D workspace of a space (notes/SPACES.md, phase 3): an orbit view about a target with
//! view presets, the matched camera as a gizmo, picking, and the G/R/S modal
//! transforms. The world is the space's (Z up); one unit is one canvas pixel at the
//! origin.

use egui::{Align2, Color32, Context, FontId, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};

use crate::canvas::{TexCache, Xf};
use crate::doc::{Document, Layer, LayerId};
use crate::persp::{self, Camera, M3, Placement, V3, add, cross, dot, mul_mm, mul_mv, normalize, scale, sub, transpose};
use crate::theme::{ACCENT, INK_2, INK_3};

/// Walls are drawn in this colour everywhere.
pub const WALL_COLOR: Color32 = Color32::from_rgb(80, 220, 230);

#[derive(Clone, Debug, PartialEq)]
pub struct View3d {
    pub space: u64,
    pub target: V3,
    pub dist: f64,
    /// Degrees around Z; 0 looks along +Y (the front view).
    pub yaw: f64,
    /// Degrees; positive looks down.
    pub pitch: f64,
    pub ortho: bool,
    /// Vertical field of view, degrees.
    pub fov: f64,
    /// Looking through the matched camera (Numpad 0).
    pub camera: bool,
}

impl View3d {
    /// Starts where the matched camera stands, looking where it looks.
    pub fn from_camera(space: u64, cam: &Camera) -> Self {
        let f = [cam.r[2][0], cam.r[2][1], cam.r[2][2]];
        let d = cam.origin_depth().max(1.0);
        Self {
            space,
            target: add(cam.center, scale(f, d)),
            dist: d,
            yaw: f[0].atan2(f[1]).to_degrees(),
            pitch: (-f[2]).clamp(-1.0, 1.0).asin().to_degrees(),
            ortho: false,
            fov: 2.0 * (cam.frame.height() as f64 * 0.5 / cam.f).atan().to_degrees(),
            camera: false,
        }
    }

    /// Default user view: pulled back and orbited from the matched camera, so the
    /// camera gizmo and the members are both in sight.
    pub fn user(space: u64, cam: &Camera) -> Self {
        let mut v = Self::from_camera(space, cam);
        v.yaw += 30.0;
        v.pitch = (v.pitch + 15.0).clamp(-89.0, 89.0);
        v.dist *= 1.8;
        v
    }

    pub fn forward(&self) -> V3 {
        let (y, p) = (self.yaw.to_radians(), self.pitch.to_radians());
        [y.sin() * p.cos(), y.cos() * p.cos(), -p.sin()]
    }

    pub fn right(&self) -> V3 {
        let y = self.yaw.to_radians();
        [y.cos(), -y.sin(), 0.0]
    }

    /// World → view rotation (rows: right, down, forward).
    pub fn rot(&self) -> M3 {
        let (r, f) = (self.right(), self.forward());
        [r, cross(f, r), f]
    }

    pub fn eye(&self) -> V3 {
        sub(self.target, scale(self.forward(), self.dist))
    }

    /// The numpad views: 1 front, 3 right, 7 top (Ctrl: the opposite side). They switch to orthographic.
    pub fn preset(&mut self, key: u8, opposite: bool) {
        let (y, p) = match (key, opposite) {
            (1, false) => (0.0, 0.0),
            (1, true) => (180.0, 0.0),
            (3, false) => (-90.0, 0.0),
            (3, true) => (90.0, 0.0),
            (7, false) => (0.0, 90.0),
            (7, true) => (0.0, -90.0),
            _ => return,
        };
        self.yaw = y;
        self.pitch = p;
        self.ortho = true;
        self.camera = false;
    }
}

/// Screen projection of one frame: perspective (`ppu` None) or orthographic.
#[derive(Clone)]
pub struct Proj {
    pub rect: Rect,
    pub r: M3,
    pub eye: V3,
    pub f: f64,
    pub c: [f64; 2],
    pub ppu: Option<f64>,
    pub near: f64,
    /// Camera view: canvas point p shows at `off + p·k`.
    pub canvas: Option<(f32, egui::Vec2)>,
}

impl Proj {
    pub fn new(view: &View3d, cam: &Camera, rect: Rect) -> Self {
        if view.camera {
            // fit the space frame into the viewport; the canvas maps by a similarity
            let fr = cam.frame;
            let k = (rect.width() / fr.width()).min(rect.height() / fr.height()) * 0.92;
            let off = rect.center().to_vec2() - fr.center().to_vec2() * k;
            return Self {
                rect,
                r: cam.r,
                eye: cam.center,
                f: cam.f * k as f64,
                c: [off.x as f64 + cam.c[0] * k as f64, off.y as f64 + cam.c[1] * k as f64],
                ppu: None,
                near: 1e-3 * cam.f,
                canvas: Some((k, off)),
            };
        }
        let half = (view.fov.to_radians() * 0.5).tan();
        let h2 = rect.height() as f64 * 0.5;
        Self {
            rect,
            r: view.rot(),
            eye: view.eye(),
            f: h2 / half,
            c: [rect.center().x as f64, rect.center().y as f64],
            ppu: view.ortho.then(|| h2 / (view.dist * half)),
            near: view.dist * 1e-3,
            canvas: None,
        }
    }

    pub fn to_view(&self, w: V3) -> V3 {
        mul_mv(&self.r, sub(w, self.eye))
    }

    pub fn view_to_screen(&self, x: V3) -> Option<Pos2> {
        match self.ppu {
            Some(k) => Some(pos2((self.c[0] + x[0] * k) as f32, (self.c[1] + x[1] * k) as f32)),
            None if x[2] > self.near * 0.5 => Some(pos2((self.c[0] + self.f * x[0] / x[2]) as f32, (self.c[1] + self.f * x[1] / x[2]) as f32)),
            None => None,
        }
    }

    pub fn project(&self, w: V3) -> Option<Pos2> {
        self.view_to_screen(self.to_view(w))
    }

    /// Segment clipped to the near plane (perspective only).
    pub fn segment(&self, a: V3, b: V3) -> Option<[Pos2; 2]> {
        let (mut va, mut vb) = (self.to_view(a), self.to_view(b));
        if self.ppu.is_none() {
            let n = self.near;
            if va[2] < n && vb[2] < n {
                return None;
            }
            if va[2] < n {
                va = add(va, scale(sub(vb, va), (n - va[2]) / (vb[2] - va[2])));
            } else if vb[2] < n {
                vb = add(vb, scale(sub(va, vb), (n - vb[2]) / (va[2] - vb[2])));
            }
        }
        Some([self.view_to_screen(va)?, self.view_to_screen(vb)?])
    }

    /// World units per screen point at a world point.
    pub fn units_per_px(&self, w: V3) -> f64 {
        match self.ppu {
            Some(k) => 1.0 / k,
            None => self.to_view(w)[2].max(self.near) / self.f,
        }
    }

    /// Ray through a screen point: (origin, unit direction).
    pub fn ray(&self, s: Pos2) -> (V3, V3) {
        let rt = transpose(&self.r);
        let (dx, dy) = (s.x as f64 - self.c[0], s.y as f64 - self.c[1]);
        match self.ppu {
            Some(k) => (add(self.eye, mul_mv(&rt, [dx / k, dy / k, 0.0])), [self.r[2][0], self.r[2][1], self.r[2][2]]),
            None => (self.eye, normalize(mul_mv(&rt, [dx / self.f, dy / self.f, 1.0]))),
        }
    }

    /// The 2D canvas itself as a projection (G/R/S on the canvas): the matched
    /// camera followed by the canvas pan and zoom.
    pub fn for_canvas(cam: &Camera, xf: &Xf, rect: Rect) -> Self {
        let k = xf.zoom;
        let off = xf.min.to_vec2() + xf.pan;
        Self {
            rect,
            r: cam.r,
            eye: cam.center,
            f: cam.f * k as f64,
            c: [off.x as f64 + cam.c[0] * k as f64, off.y as f64 + cam.c[1] * k as f64],
            ppu: None,
            near: 1e-3 * cam.f,
            canvas: Some((k, off)),
        }
    }

    /// Canvas drawing transform in camera view.
    pub fn canvas_xf(&self) -> Option<Xf> {
        self.canvas.map(|(k, off)| Xf { min: Pos2::ZERO, pan: off, zoom: k })
    }

    /// This view as a camera whose canvas is the screen (points), for the GPU
    /// renderer. Orthographic views become a camera far behind with a long
    /// lens (a thousand times the distance: under a pixel from true
    /// orthographic on screen).
    pub fn camera(&self, base: &Camera) -> Camera {
        let mut c = base.clone();
        c.r = self.r;
        c.c = self.c;
        c.frame = self.rect;
        match self.ppu {
            None => {
                c.f = self.f;
                c.center = self.eye;
            }
            Some(k) => {
                // `near` is a thousandth of the view distance
                let dist = self.near * 1e3;
                let back = dist * 1e3;
                let fwd = [self.r[2][0], self.r[2][1], self.r[2][2]];
                c.center = sub(self.eye, scale(fwd, back));
                c.f = k * (dist + back);
            }
        }
        c
    }
}

/// What the 3D view asks the GPU renderer for: the document through the
/// canvas transform (camera view), or the space's layers through the view's
/// own camera (free views; `moving` while orbiting or transforming, so 3D
/// layers keep their pictures until it rests).
pub enum Layers<'a> {
    Canvas(&'a Xf),
    Free { cam: &'a Camera, space: u64, moving: bool },
}

/// Draws the layers on the GPU into the painter's clip rectangle; false when
/// there is no GPU renderer (egui meshes are drawn instead).
pub type GpuLayers<'a> = &'a mut dyn FnMut(&Painter, Layers) -> bool;

/// 1-2-5 step near `x`.
fn nice(x: f64) -> f64 {
    let e = 10f64.powf(x.max(1e-9).log10().floor());
    let m = x / e;
    (if m < 1.5 { 1.0 } else if m < 3.5 { 2.0 } else if m < 7.5 { 5.0 } else { 10.0 }) * e
}

/// Members of a space with their placements.
fn members<'a>(doc: &'a Document, space: u64) -> impl Iterator<Item = (&'a Layer, &'a Placement)> {
    doc.layers.iter().filter_map(move |l| l.place.as_ref().filter(|p| p.space == space).map(|p| (l, p)))
}

/// World point of a content point on a placed layer.
fn content_to_world(pl: &Placement, m: &M3, t: V3, p: Pos2) -> V3 {
    let q = [(p.x - pl.anchor.x) as f64, (p.y - pl.anchor.y) as f64, 0.0];
    add(t, mul_mv(m, q))
}

/// Draws the workspace. Camera view reuses the 2D renderer (it is the same picture).
#[allow(clippy::too_many_arguments)]
/// The light compass: a fixed widget on the left of the 3D view. A sphere seen
/// through the view's own rotation, so its world axes turn as the view orbits; the
/// light is a sun on the sphere with an arrow to the centre (the way it shines).
/// Hovered, three rings around the world axes turn the light about that axis.
pub struct Compass {
    pub c: Pos2,
    pub r: f32,
}

/// What a press on the compass grabs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompassPart {
    /// The ring around world axis 0/1/2, at angle `t` on it.
    Ring(usize, f64),
    /// The sun: dragged over the sphere, on the half it was grabbed on.
    Sun { front: bool },
    /// The compass body (takes the press, does nothing).
    Body,
}

impl Compass {
    pub fn new(rect: Rect) -> Self {
        Self { c: pos2(rect.left() + 100.0, rect.center().y), r: 60.0 }
    }

    /// Screen point and depth (positive: away from the viewer) of a world direction.
    fn show(&self, proj: &Proj, v: V3) -> (Pos2, f64) {
        let q = mul_mv(&proj.r, v);
        (self.c + vec2(q[0] as f32, q[1] as f32) * self.r, q[2])
    }

    /// Two world axes spanning the ring around `axis` (right-handed with it).
    fn ring_basis(axis: usize) -> (V3, V3) {
        let e = |i: usize| {
            let mut v = [0.0; 3];
            v[i] = 1.0;
            v
        };
        (e((axis + 1) % 3), e((axis + 2) % 3))
    }

    fn ring_point(axis: usize, t: f64) -> V3 {
        let (u, w) = Self::ring_basis(axis);
        add(scale(u, t.cos()), scale(w, t.sin()))
    }

    /// Where the sun shows: the light comes from -dir.
    pub fn sun(&self, proj: &Proj, l: &persp::Light) -> (Pos2, f64) {
        self.show(proj, scale(l.dir(), -0.92))
    }

    pub fn contains(&self, p: Pos2) -> bool {
        p.distance(self.c) < self.r + 14.0
    }

    pub fn hit(&self, proj: &Proj, l: Option<&persp::Light>, p: Pos2) -> Option<CompassPart> {
        if !self.contains(p) {
            return None;
        }
        let Some(l) = l else { return Some(CompassPart::Body) };
        let (sp, sz) = self.sun(proj, l);
        if sp.distance(p) < 13.0 {
            return Some(CompassPart::Sun { front: sz <= 0.0 });
        }
        // nearest ring point; back halves count as a little farther
        let mut best: Option<(f32, usize, f64)> = None;
        for axis in 0..3 {
            for k in 0..96 {
                let t = k as f64 / 96.0 * std::f64::consts::TAU;
                let (q, z) = self.show(proj, Self::ring_point(axis, t));
                let d = q.distance(p) + if z > 0.0 { 3.0 } else { 0.0 };
                if d < 8.0 && best.is_none_or(|b| d < b.0) {
                    best = Some((d, axis, t));
                }
            }
        }
        Some(best.map_or(CompassPart::Body, |(_, a, t)| CompassPart::Ring(a, t)))
    }

    /// Angle change along ring `axis` at `t` for a pointer move `d`: the move
    /// projected on the ring's screen tangent there.
    pub fn ring_step(&self, proj: &Proj, axis: usize, t: f64, d: egui::Vec2) -> f64 {
        let (u, w) = Self::ring_basis(axis);
        let tan = add(scale(u, -t.sin()), scale(w, t.cos()));
        let q = mul_mv(&proj.r, tan);
        let tv = vec2(q[0] as f32, q[1] as f32) * self.r;
        let n2 = tv.length_sq().max((self.r * 0.25).powi(2));
        (d.dot(tv) / n2) as f64
    }

    /// The light direction that puts the sun under `p` (on the front or back half).
    pub fn sun_dir(&self, proj: &Proj, p: Pos2, front: bool) -> V3 {
        let mut o = (p - self.c) / (self.r * 0.92);
        if o.length() > 1.0 {
            o = o.normalized();
        }
        let z = ((1.0 - o.length_sq()).max(0.0) as f64).sqrt() * if front { -1.0 } else { 1.0 };
        let s = mul_mv(&transpose(&proj.r), [o.x as f64, o.y as f64, z]);
        scale(normalize(s), -1.0)
    }

    /// `active`: the ring being dragged (drawn alone, brighter).
    pub fn draw(&self, painter: &Painter, proj: &Proj, l: Option<&persp::Light>, hovered: bool, active: Option<usize>) {
        let (c, r) = (self.c, self.r);
        painter.circle_filled(c, r + 10.0, Color32::from_black_alpha(70));
        painter.circle_stroke(c, r, Stroke::new(1.0, Color32::from_white_alpha(40)));
        // the floor ring always (faint); all three rings while hovered
        let ring = |axis: usize, alpha: f32, width: f32| {
            let col = persp::AXIS_COLORS[axis];
            let n = 72;
            for k in 0..n {
                let (a, za) = self.show(proj, Self::ring_point(axis, k as f64 / n as f64 * std::f64::consts::TAU));
                let (b, zb) = self.show(proj, Self::ring_point(axis, (k + 1) as f64 / n as f64 * std::f64::consts::TAU));
                let a2 = if za + zb > 0.0 { alpha * 0.3 } else { alpha };
                painter.line_segment([a, b], Stroke::new(width, col.gamma_multiply(a2)));
            }
        };
        match (l.is_some() && hovered, active) {
            (_, Some(a)) => ring(a, 1.0, 2.6),
            (true, None) => {
                for a in 0..3 {
                    ring(a, 0.9, 1.8);
                }
            }
            _ => ring(2, 0.35, 1.0),
        }
        // world axes, the far ones first and dimmed
        let mut axes: Vec<(usize, Pos2, f64)> = (0..3)
            .map(|i| {
                let mut v = [0.0; 3];
                v[i] = 0.78;
                let (q, z) = self.show(proj, v);
                (i, q, z)
            })
            .collect();
        axes.sort_by(|a, b| b.2.total_cmp(&a.2));
        for (i, q, z) in axes {
            let col = persp::AXIS_COLORS[i].gamma_multiply(if z > 0.0 { 0.45 } else { 1.0 });
            painter.line_segment([c, q], Stroke::new(1.6, col));
            painter.circle_filled(q, 7.0, col);
            painter.text(q, Align2::CENTER_CENTER, ["X", "Y", "Z"][i], FontId::proportional(9.5), Color32::from_black_alpha(220));
        }
        // the light: a sun on the sphere, an arrow along its direction to the centre
        if let Some(l) = l {
            let (s, z) = self.sun(proj, l);
            let col = Color32::from_rgb(255, 214, 102).gamma_multiply(if z > 0.0 { 0.5 } else { 1.0 });
            if (c - s).length() > 16.0 {
                let dir = (c - s).normalized();
                painter.line_segment([s + dir * 10.0, c - dir * 5.0], Stroke::new(2.0, col));
                let n = vec2(-dir.y, dir.x);
                painter.add(Shape::convex_polygon(vec![c, c - dir * 9.0 + n * 5.0, c - dir * 9.0 - n * 5.0], col, Stroke::NONE));
            }
            painter.circle_filled(s, 6.0, col);
            for k in 0..8 {
                let a = k as f32 * std::f32::consts::TAU / 8.0;
                let v = vec2(a.cos(), a.sin());
                painter.line_segment([s + v * 8.5, s + v * 12.0], Stroke::new(1.4, col));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw(painter: &Painter, ctx: &Context, doc: &Document, view: &View3d, proj: &Proj, cam: &Camera, cache: &mut TexCache, sel: Option<LayerId>, moving: bool, gpu: GpuLayers) {
    let rect = proj.rect;
    if let Some(xf) = proj.canvas_xf() {
        let fr = xf.rect_w2s(cam.frame);
        let clip = painter.with_clip_rect(fr.intersect(rect));
        if !gpu(&clip, Layers::Canvas(&xf)) {
            crate::canvas::draw_doc(&clip, ctx, doc, &xf, cache, None);
        }
        painter.rect_stroke(fr, 0.0, Stroke::new(1.0, INK_3()), egui::StrokeKind::Outside);
        draw_selection(painter, doc, proj, sel);
        return;
    }
    // grid on the zero plane (eye level, the horizon) with the X and Y axes
    let g = nice(cam.frame.width().max(cam.frame.height()) as f64 / 8.0);
    let n = 20i32;
    let e = g * n as f64;
    for i in -n..=n {
        let t = i as f64 * g;
        let c = if i == 0 { None } else { Some(Color32::from_white_alpha(if i % 5 == 0 { 46 } else { 22 })) };
        for (a, b, axis) in [([-e, t, 0.0], [e, t, 0.0], 0usize), ([t, -e, 0.0], [t, e, 0.0], 1)] {
            if let Some(s) = proj.segment(a, b) {
                let col = c.unwrap_or(persp::AXIS_COLORS[axis].gamma_multiply(0.85));
                painter.line_segment(s, Stroke::new(if c.is_none() { 1.4 } else { 1.0 }, col));
            }
        }
    }
    camera_gizmo(painter, proj, cam);
    if let Some(sp) = doc.spaces.iter().find(|s| s.id == view.space) {
        for w in &sp.walls {
            let Some(f) = persp::wall_frame(cam, w) else { continue };
            let q: Vec<V3> = w.corners.iter().filter_map(|p| f.hit(cam, *p)).collect();
            if q.len() == 4 {
                for i in 0..4 {
                    if let Some(s) = proj.segment(q[i], q[(i + 1) % 4]) {
                        painter.line_segment(s, Stroke::new(1.2, WALL_COLOR));
                    }
                }
            }
        }
    }

    // placed layers: on the GPU (masks, groups, blends, depth-tested sides), or
    // as egui meshes far to near
    let vc = proj.camera(cam);
    if !gpu(painter, Layers::Free { cam: &vc, space: view.space, moving }) {
        let mut list: Vec<(&Layer, &Placement, f64)> = members(doc, view.space)
            .filter(|(l, _)| l.visible && l.opacity > 0.0)
            .map(|(l, p)| (l, p, proj.to_view(p.world_affine().1)[2]))
            .collect();
        list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let light = doc.spaces.iter().find(|s| s.id == view.space).and_then(|s| s.light);
        for (l, pl, _) in list {
            draw_plane(painter, ctx, l, pl, proj, cache, light.as_ref());
        }
    }
    draw_selection(painter, doc, proj, sel);
    // origin
    if let Some(o) = proj.project([0.0; 3]) {
        painter.circle_stroke(o, 3.5, Stroke::new(1.2, INK_2()));
    }
}

/// Like the canvas: thick layers are shaded by the space's light (sides and the
/// cap facing this view), flat ones are not.
fn draw_plane(painter: &Painter, ctx: &Context, l: &Layer, pl: &Placement, proj: &Proj, cache: &mut TexCache, light: Option<&persp::Light>) {
    let Some(b) = l.bounds() else { return };
    let (m, t) = pl.world_affine();
    let corners: Vec<Option<Pos2>> = [b.left_top(), b.right_top(), b.right_bottom(), b.left_bottom()]
        .iter()
        .map(|p| proj.project(content_to_world(pl, &m, t, *p)))
        .collect();
    // texture resolution from the projected size
    let shown = corners.iter().flatten().copied().collect::<Vec<_>>();
    let res = if shown.len() >= 2 {
        let sz = Rect::from_points(&shown).size().max_elem() as f64;
        let k = sz / b.size().max_elem().max(1.0) as f64 * ctx.pixels_per_point() as f64;
        2f32.powf((k.max(1e-3) as f32).log2().ceil()).clamp(1.0 / 16.0, 2.0)
    } else {
        0.25
    };
    let Some((tex, rect, size)) = cache.placed(ctx, l, res) else { return };
    let op = l.opacity.clamp(0.0, 1.0);
    let grid = if shown.len() == 4 { crate::canvas::grid_for([shown[0], shown[1], shown[2], shown[3]], 4096.0) } else { (12, 12) };
    let face = |off: f64| {
        let t = add(t, scale(pl.normal(), off));
        move |p: Pos2| proj.project(content_to_world(pl, &m, t, p))
    };
    if pl.thick <= 0.0 {
        painter.add(crate::canvas::face_mesh(tex, rect, size, face(0.0), grid, Color32::WHITE.gamma_multiply(op)));
        return;
    }
    // towards the viewer: the eye (perspective) or against the view axis (ortho)
    let fwd = proj.r[2];
    let to_eye = |w: V3| if proj.ppu.is_some() { scale(fwd, -1.0) } else { sub(proj.eye, w) };
    let (off, n) = crate::extrude::visible_cap(pl, &to_eye);
    let cap = crate::canvas::cap_tint(op, light.map_or(1.0, |l| l.shade(n)));
    // engraved: the floor under the inner walls (not cut by the shape here)
    if pl.engrave {
        painter.add(crate::canvas::face_mesh(tex, rect, size, face(off), grid, cap));
    }
    if let Some(edges) = cache.outline(l, res) {
        let sides = crate::extrude::sides(&edges, pl, &|w| proj.project(w), &to_eye, &|w| proj.to_view(w)[2], light, crate::canvas::SIDE_SHADE);
        painter.add(Shape::mesh(crate::canvas::side_mesh(&sides, op)));
    }
    if !pl.engrave {
        painter.add(crate::canvas::face_mesh(tex, rect, size, face(off), grid, cap));
    }
}

fn draw_selection(painter: &Painter, doc: &Document, proj: &Proj, sel: Option<LayerId>) {
    let Some(l) = sel.and_then(|id| doc.get(id)) else { return };
    let (Some(pl), Some(b)) = (l.place.as_ref(), l.bounds()) else { return };
    let (m, t) = pl.world_affine();
    let c = [b.left_top(), b.right_top(), b.right_bottom(), b.left_bottom()].map(|p| content_to_world(pl, &m, t, p));
    for i in 0..4 {
        if let Some(s) = proj.segment(c[i], c[(i + 1) % 4]) {
            painter.line_segment(s, Stroke::new(1.6, ACCENT));
        }
    }
    if let Some(o) = proj.project(t) {
        painter.circle_filled(o, 3.0, ACCENT);
    }
}

/// The matched camera as a frustum with its frame and an "up" marker.
fn camera_gizmo(painter: &Painter, proj: &Proj, cam: &Camera) {
    let d = cam.origin_depth().max(1.0) * 0.18;
    // seen from (nearly) its own position the frustum would just frame the screen
    if proj.ppu.is_none() && crate::persp::norm(sub(proj.eye, cam.center)) < d * 0.5 {
        return;
    }
    let rt = transpose(&cam.r);
    let fr = cam.frame;
    let at = |p: Pos2| add(cam.center, mul_mv(&rt, [(p.x as f64 - cam.c[0]) / cam.f * d, (p.y as f64 - cam.c[1]) / cam.f * d, d]));
    let c = [at(fr.left_top()), at(fr.right_top()), at(fr.right_bottom()), at(fr.left_bottom())];
    let st = Stroke::new(1.2, INK_2());
    for i in 0..4 {
        if let Some(s) = proj.segment(c[i], c[(i + 1) % 4]) {
            painter.line_segment(s, st);
        }
        if let Some(s) = proj.segment(cam.center, c[i]) {
            painter.line_segment(s, Stroke::new(1.0, INK_3()));
        }
    }
    let top = at(pos2(fr.center().x, fr.top() - fr.height() * 0.12));
    if let (Some(a), Some(b), Some(t)) = (proj.project(c[0]), proj.project(c[1]), proj.project(top)) {
        let (a, b) = (a.lerp(b, 0.3), a.lerp(b, 0.7));
        painter.add(Shape::convex_polygon(vec![a, b, t], INK_3().gamma_multiply(0.6), Stroke::NONE));
    }
}

/// Topmost member of the space under a screen point (free views; camera view uses
/// the 2D hit test on the canvas point).
pub fn pick(doc: &Document, proj: &Proj, space: u64, s: Pos2) -> Option<LayerId> {
    let (o, d) = proj.ray(s);
    let mut best: Option<(f64, LayerId)> = None;
    for (l, pl) in members(doc, space) {
        if !l.visible || l.locked || l.mask_of.is_some() {
            continue;
        }
        let Some(b) = l.bounds() else { continue };
        let (m, t) = pl.world_affine();
        let (u, v) = ([m[0][0], m[1][0], m[2][0]], [m[0][1], m[1][1], m[2][1]]);
        let n = normalize(cross(u, v));
        let den = dot(n, d);
        if den.abs() < 1e-12 {
            continue;
        }
        let tt = dot(n, sub(t, o)) / den;
        if tt <= 0.0 && proj.ppu.is_none() {
            continue;
        }
        let x = sub(add(o, scale(d, tt)), t);
        // plane coordinates; u and v may be oblique (walls follow their quad)
        let (uu, uv, vv) = (dot(u, u), dot(u, v), dot(v, v));
        let det = uu * vv - uv * uv;
        if det.abs() < 1e-18 {
            continue;
        }
        let (xu, xv) = (dot(x, u), dot(x, v));
        let q = pos2(((xu * vv - xv * uv) / det) as f32 + pl.anchor.x, ((xv * uu - xu * uv) / det) as f32 + pl.anchor.y);
        if b.contains(q) && best.is_none_or(|(bt, _)| tt < bt) {
            best = Some((tt, l.id));
        }
    }
    best.map(|b| b.1)
}

// ---------------------------------------------------------------- navigation

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Nav {
    Orbit,
    Pan,
    Zoom,
}

pub fn navigate(view: &mut View3d, proj: &Proj, nav: Nav, d: egui::Vec2) {
    match nav {
        Nav::Orbit => {
            view.camera = false;
            view.yaw += d.x as f64 * 0.4;
            view.pitch = (view.pitch + d.y as f64 * 0.4).clamp(-90.0, 90.0);
        }
        Nav::Pan => {
            let k = proj.units_per_px(view.target);
            let (r, f) = (view.right(), view.forward());
            let down = cross(f, r);
            view.target = sub(view.target, add(scale(r, d.x as f64 * k), scale(down, d.y as f64 * k)));
            view.camera = false;
        }
        Nav::Zoom => zoom(view, (d.x - d.y) as f64 * 0.006),
    }
}

/// Dolly in (`amount` > 0) or out.
pub fn zoom(view: &mut View3d, amount: f64) {
    view.camera = false;
    view.dist = (view.dist * (-amount).exp()).clamp(1.0, 1e7);
}

// ---------------------------------------------------------------- G / R / S

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Op {
    Grab,
    Rotate,
    Scale,
}

#[derive(Clone, Debug)]
pub struct Modal {
    pub op: Op,
    pub id: LayerId,
    pub orig: Placement,
    pub start: Pos2,
    pub center: Pos2,
    pub axis: Option<usize>,
    pub local: bool,
    pub typed: String,
    /// Rotate: the pointer's last angle round the centre and the turn so far,
    /// summed step by step (one angle against the start jumped by a full turn
    /// where the pointer crossed the −X side; 36° at Shift's tenth).
    turn: std::cell::Cell<(f32, f64)>,
}

impl Modal {
    pub fn new(op: Op, id: LayerId, orig: Placement, start: Pos2, proj: &Proj) -> Self {
        let center = proj.project(orig.world_affine().1).unwrap_or(start);
        Self { op, id, orig, start, center, axis: None, local: false, typed: String::new(), turn: std::cell::Cell::new(((start - center).angle(), 0.0)) }
    }

    /// X/Y/Z: global axis → local axis → free, on repeated presses.
    pub fn press_axis(&mut self, a: usize) {
        match (self.axis, self.local) {
            (Some(x), false) if x == a => self.local = true,
            (Some(x), true) if x == a => {
                self.axis = None;
                self.local = false;
            }
            _ => {
                self.axis = Some(a);
                self.local = false;
            }
        }
    }

    pub fn type_char(&mut self, c: char) {
        match c {
            '-' => {
                if self.typed.starts_with('-') {
                    self.typed.remove(0);
                } else {
                    self.typed.insert(0, '-');
                }
            }
            '0'..='9' | '.' => self.typed.push(c),
            _ => {}
        }
    }

    fn typed_value(&self) -> Option<f64> {
        let t = self.typed.trim_start_matches('-');
        if t.is_empty() {
            return None;
        }
        let v: f64 = t.parse().ok()?;
        Some(if self.typed.starts_with('-') { -v } else { v })
    }

    fn axis_dir(&self) -> Option<V3> {
        let a = self.axis?;
        if self.local {
            let w = mul_mm(&self.orig.base_r, &persp::euler_xyz(self.orig.rot));
            Some(normalize([w[0][a], w[1][a], w[2][a]]))
        } else {
            let mut e = [0.0; 3];
            e[a] = 1.0;
            Some(e)
        }
    }

    /// The placement for the current pointer position.
    pub fn apply(&self, proj: &Proj, cur: Pos2, ctrl: bool, shift: bool) -> Placement {
        let mut pl = self.orig.clone();
        let t = self.orig.world_affine().1;
        let md = cur - self.start;
        let fine = if shift { 0.1 } else { 1.0 };
        match self.op {
            Op::Grab => {
                let d = match (self.axis_dir(), self.typed_value()) {
                    (Some(u), Some(v)) => scale(u, v),
                    (None, Some(v)) => [v, 0.0, 0.0],
                    (Some(u), None) => {
                        let l = proj.units_per_px(t) * 50.0;
                        let su = match (proj.project(t), proj.project(add(t, scale(u, l)))) {
                            (Some(a), Some(b)) => (b - a) / l as f32,
                            _ => egui::Vec2::ZERO,
                        };
                        let mut amount = if su.length_sq() > 1e-12 { (md.dot(su) / su.length_sq()) as f64 * fine } else { 0.0 };
                        if ctrl {
                            amount = (amount / 10.0).round() * 10.0;
                        }
                        scale(u, amount)
                    }
                    (None, None) => {
                        let k = proj.units_per_px(t) * fine;
                        let (r, f) = (proj.r[0], proj.r[2]);
                        let down = cross(f, r);
                        let mut d = add(scale(r, md.x as f64 * k), scale(down, md.y as f64 * k));
                        if ctrl {
                            d = d.map(|x| (x / 10.0).round() * 10.0);
                        }
                        d
                    }
                };
                pl.shift_world(d);
            }
            Op::Rotate => {
                let fwd = proj.r[2];
                let (u, mut th) = match self.typed_value() {
                    Some(v) => (self.axis_dir().unwrap_or(fwd), v.to_radians()),
                    None => {
                        let a1 = (cur - self.center).angle();
                        let (last, sum) = self.turn.get();
                        let step = ((a1 - last) as f64 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                        let sum = sum + step;
                        self.turn.set((a1, sum));
                        let th = sum * fine;
                        match self.axis_dir() {
                            Some(u) => (u, th * if dot(u, fwd) < 0.0 { -1.0 } else { 1.0 }),
                            None => (fwd, th),
                        }
                    }
                };
                if ctrl {
                    th = (th.to_degrees() / 5.0).round() * 5.0;
                    th = th.to_radians();
                }
                let w = mul_mm(&self.orig.base_r, &persp::euler_xyz(self.orig.rot));
                let w2 = mul_mm(&persp::rodrigues(scale(normalize(u), th)), &w);
                let inv = persp::invert(&self.orig.base_r).unwrap_or_else(|| transpose(&self.orig.base_r));
                pl.rot = persp::euler_from(&mul_mm(&inv, &w2));
            }
            Op::Scale => {
                let mut f = match self.typed_value() {
                    Some(v) => v,
                    None => {
                        let d0 = (self.start - self.center).length().max(1.0) as f64;
                        let d1 = (cur - self.center).length() as f64;
                        1.0 + (d1 / d0 - 1.0) * fine
                    }
                };
                if ctrl {
                    f = (f * 10.0).round() / 10.0;
                }
                pl.scale = (self.orig.scale * f).max(0.01);
            }
        }
        pl
    }

    pub fn label(&self) -> String {
        let op = match self.op {
            Op::Grab => crate::i18n::tr("이동"),
            Op::Rotate => crate::i18n::tr("회전"),
            Op::Scale => crate::i18n::tr("크기"),
        };
        let axis = match self.axis {
            Some(a) => crate::i18n::trf(" · {} 축{}", &[format!("{}", persp::AXIS_NAMES[a]), format!("{}", if self.local { crate::i18n::tr(" (로컬)") } else { "" })]),
            None => String::new(),
        };
        let typed = if self.typed.is_empty() { String::new() } else { format!(" · {}", self.typed) };
        crate::i18n::trf("{}{}{}   X/Y/Z 축 · 숫자 입력 · Ctrl 스냅 · Shift 정밀 · Enter/클릭 확정 · Esc/우클릭 취소", &[format!("{op}"), format!("{axis}"), format!("{typed}")])
    }
}

/// Label at the top-left of the viewport.
pub fn hud(painter: &Painter, rect: Rect, text: &str) {
    painter.text(rect.left_top() + vec2(96.0, 92.0), Align2::LEFT_TOP, text, FontId::proportional(13.0), INK_2());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam() -> Camera {
        // the same synthetic room as the solver tests, solved from exact lines
        let fwd = normalize([0.45, 0.85, -0.32]);
        let right = normalize(cross(fwd, [0.0, 0.0, 1.0]));
        let down = cross(fwd, right);
        Camera {
            f: 1100.0,
            c: [800.0, 500.0],
            r: [right, down, fwd],
            center: add(scale(fwd, -1400.0), [60.0, 0.0, 0.0]),
            long_side: 1600.0,
            frame: Rect::from_min_max(pos2(0.0, 0.0), pos2(1600.0, 1000.0)),
            line_err: vec![],
            rms_deg: 0.0,
            f_assumed: false,
            floor_z: 0.0,
            ref_pt: [0.0; 3],
        }
    }

    fn setup() -> (Camera, View3d, Proj, Placement) {
        let c = cam();
        let v = View3d::user(1, &c);
        let p = Proj::new(&v, &c, Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
        let pl = Placement::facing(1, &c, pos2(700.0, 450.0));
        (c, v, p, pl)
    }

    #[test]
    fn compass_sun_follows_the_pointer_and_rings_turn_about_their_axis() {
        let (_, _, p, _) = setup();
        let k = Compass::new(p.rect);
        // the sun lands under the pointer (front half), through the light's angles
        let at = k.c + vec2(25.0, -18.0);
        let l = persp::Light::from_dir(k.sun_dir(&p, at, true), 0.3);
        let (s, z) = k.sun(&p, &l);
        assert!(s.distance(at) < 1.0 && z < 0.0, "{s:?} vs {at:?}");
        // a move along a ring's screen tangent turns forward on it, by about the
        // move over the tangent's length
        for axis in 0..3 {
            let t: f64 = 0.7;
            let (u, w) = Compass::ring_basis(axis);
            let q = mul_mv(&p.r, add(scale(u, -t.sin()), scale(w, t.cos())));
            let d = vec2(q[0] as f32, q[1] as f32).normalized() * 4.0;
            let dt = k.ring_step(&p, axis, t, d);
            assert!(dt > 0.0, "axis {axis}");
            let (a0, _) = k.show(&p, Compass::ring_point(axis, t));
            let (a1, _) = k.show(&p, Compass::ring_point(axis, t + dt));
            if (a1 - a0).length() > 0.5 {
                assert!((a1 - a0).normalized().dot(d.normalized()) > 0.9, "axis {axis}: the ring point follows the pointer");
            }
        }
    }

    #[test]
    fn camera_view_matches_the_canvas() {
        let c = cam();
        let mut v = View3d::user(1, &c);
        v.camera = true;
        let p = Proj::new(&v, &c, Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
        let xf = p.canvas_xf().unwrap();
        for w in [[0.0, 0.0, 0.0], [120.0, -40.0, 60.0]] {
            let a = p.project(w).unwrap();
            let b = xf.w2s(c.project(w).unwrap());
            assert!(a.distance(b) < 1e-2, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn typed_grab_and_rotate() {
        let (_, _, p, pl) = setup();
        let mut m = Modal::new(Op::Grab, 1, pl.clone(), pos2(600.0, 400.0), &p);
        m.press_axis(2);
        for ch in "-25".chars() {
            m.type_char(ch);
        }
        let out = m.apply(&p, pos2(600.0, 400.0), false, false);
        let d = sub(out.world_affine().1, pl.world_affine().1);
        assert!(norm_close(d, [0.0, 0.0, -25.0]));

        let mut m = Modal::new(Op::Rotate, 1, pl.clone(), pos2(600.0, 400.0), &p);
        m.press_axis(2);
        for ch in "90".chars() {
            m.type_char(ch);
        }
        let out = m.apply(&p, pos2(600.0, 400.0), false, false);
        let w0 = mul_mm(&pl.base_r, &persp::euler_xyz(pl.rot));
        let w1 = mul_mm(&out.base_r, &persp::euler_xyz(out.rot));
        let want = mul_mm(&persp::rodrigues([0.0, 0.0, std::f64::consts::FRAC_PI_2]), &w0);
        for i in 0..3 {
            for j in 0..3 {
                assert!((w1[i][j] - want[i][j]).abs() < 1e-9);
            }
        }
        // the plane origin stays put while rotating
        assert!(norm_close(sub(out.world_affine().1, pl.world_affine().1), [0.0; 3]));
    }

    #[test]
    fn scale_and_axis_cycle() {
        let (_, _, p, pl) = setup();
        let mut m = Modal::new(Op::Scale, 1, pl, pos2(600.0, 400.0), &p);
        m.type_char('2');
        assert!((m.apply(&p, pos2(0.0, 0.0), false, false).scale - 2.0).abs() < 1e-12);
        m.press_axis(0);
        assert_eq!((m.axis, m.local), (Some(0), false));
        m.press_axis(0);
        assert_eq!((m.axis, m.local), (Some(0), true));
        m.press_axis(0);
        assert_eq!((m.axis, m.local), (None, false));
    }

    #[test]
    fn picking_hits_the_plane() {
        let (_, _, p, pl) = setup();
        let mut doc = Document::default();
        let id = doc.insert(
            "t".into(),
            crate::doc::LayerKind::Shape(crate::doc::ShapeLayer {
                kind: crate::doc::ShapeKind::Rect,
                a: pos2(600.0, 400.0),
                b: pos2(800.0, 500.0),
                width: 4.0,
                color: Color32::WHITE,
                fill: Some(Color32::WHITE),
                rotation: 0.0,
            }),
            None,
        );
        doc.get_mut(id).unwrap().place = Some(pl.clone());
        let (m, t) = pl.world_affine();
        let inside = p.project(content_to_world(&pl, &m, t, pos2(700.0, 450.0))).unwrap();
        let outside = p.project(content_to_world(&pl, &m, t, pos2(1000.0, 450.0))).unwrap();
        assert_eq!(pick(&doc, &p, 1, inside), Some(id));
        assert_eq!(pick(&doc, &p, 1, outside), None);
    }

    fn norm_close(a: V3, b: V3) -> bool {
        crate::persp::norm(sub(a, b)) < 1e-6
    }
}
