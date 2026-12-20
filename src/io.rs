// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! Image import and the `.void` project format (a zip with doc.json, the
//! original photo files and raw raster tiles).

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::Arc;

use egui::{Color32, Rect, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::doc::*;
use crate::raster::{RasterLayer, TILE, Tile};
use crate::vector::VStroke;

pub fn decode_image(bytes: Vec<u8>, ext_hint: Option<&str>) -> Result<ImageSource, String> {
    use image::ImageDecoder;
    // HEIC/HEIF (phone photos): through ffmpeg, which the app has anyway; the
    // original file is kept as it is, as for every photo
    if is_heif(&bytes) {
        let img = crate::video::decode_heif(&bytes)?;
        return Ok(ImageSource { id: next_rev(), rgba: Arc::new(img), encoded: Arc::new(bytes), ext: "heic".into(), logical: None, nv12: None });
    }
    let reader = image::ImageReader::new(Cursor::new(&bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    let fmt = reader.format();
    let mut dec = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = dec.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(dec).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let ext = fmt
        .and_then(|f| f.extensions_str().first().map(|s| s.to_string()))
        .or_else(|| ext_hint.map(|s| s.to_string()))
        .unwrap_or_else(|| "bin".into());
    Ok(ImageSource { id: next_rev(), rgba: Arc::new(img.to_rgba8()), encoded: Arc::new(bytes), ext, logical: None, nv12: None })
}

pub fn load_image_file(path: &Path) -> Result<ImageSource, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    decode_image(bytes, path.extension().and_then(|e| e.to_str())).map_err(|e| format!("{}: {e}", path.display()))
}

/// A file read for the document, not in it yet.
pub enum Import {
    /// (decoded later, for the timeline)
    Sound(std::path::PathBuf),
    /// With its first frame.
    Video { path: std::path::PathBuf, info: crate::video::VideoInfo, src: ImageSource },
    Photo { name: String, src: ImageSource },
}

/// Reads a photo, video or sound file (slow: on a worker).
pub fn import_file(p: std::path::PathBuf) -> Result<Import, String> {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if crate::audio::AUDIO_EXTS.contains(&ext.as_str()) {
        return Ok(Import::Sound(p));
    }
    // an animated GIF is a video (a clip on the timeline, looping); a
    // still one is a photo
    let animated_gif = crate::video::is_gif(&p) && crate::video::probe(&p).is_ok_and(|i| i.duration > i.frame_len() * 1.5);
    if crate::video::VIDEO_EXTS.contains(&ext.as_str()) || animated_gif {
        let read = || {
            let info = crate::video::probe(&p)?;
            let img = crate::video::frame_at(&p, 0.0, info.preview_size(crate::video::PREVIEW_SIDE))?;
            Ok::<_, String>((info, img))
        };
        let (info, img) = read().map_err(|e| format!("{}: {e}", p.display()))?;
        let src = ImageSource { id: next_rev(), rgba: Arc::new(img), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([info.width, info.height]), nv12: None };
        return Ok(Import::Video { path: p, info, src });
    }
    let src = load_image_file(&p)?;
    let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or(crate::i18n::tr("사진")).to_string();
    Ok(Import::Photo { name, src })
}

pub fn image_from_rgba(img: image::RgbaImage) -> ImageSource {
    let mut png = Vec::new();
    let _ = image::DynamicImage::ImageRgba8(img.clone()).write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png);
    ImageSource { id: next_rev(), rgba: Arc::new(img), encoded: Arc::new(png), ext: "png".into(), logical: None, nv12: None }
}

pub const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "heic", "heif"];

/// An HEIF still (HEIC from phones): the ISO box `ftyp` with an HEIF brand.
pub fn is_heif(b: &[u8]) -> bool {
    b.len() >= 12 && &b[4..8] == b"ftyp" && matches!(&b[8..12], b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1")
}

// ---------------------------------------------------------------- project

#[derive(Serialize, Deserialize)]
struct FileDoc {
    version: u32,
    next_id: u64,
    export_frame: Option<[f32; 4]>,
    layers: Vec<FileLayer>,
    #[serde(default)]
    spaces: Vec<crate::persp::Space>,
    #[serde(default)]
    timeline: crate::anim::Timeline,
    #[serde(default)]
    cameras: Vec<crate::anim::CanvasCam>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<crate::doc::Group>,
    /// Sound clips of files before 0.54.0; they load as sound layers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    audio: Vec<crate::anim::AudioClip>,
}

#[derive(Serialize, Deserialize)]
struct FileLayer {
    id: u64,
    name: String,
    visible: bool,
    locked: bool,
    opacity: f32,
    kind: FileKind,
    #[serde(default)]
    place: Option<crate::persp::Placement>,
    #[serde(default)]
    anim: Option<crate::anim::Anim>,
    #[serde(default)]
    mask_of: Option<LayerId>,
    #[serde(default)]
    mask_anchor: Option<(LayerId, [f32; 2])>,
    #[serde(default)]
    mask_pose: Option<[f32; 2]>,
    #[serde(default)]
    mask_invert: bool,
    #[serde(default = "unit_res")]
    mask_res: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    group: Option<u64>,
}

fn unit_res() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize)]
enum FileKind {
    Image {
        file: String,
        center: [f32; 2],
        scale: f32,
        rotation: f32,
        crop: [f32; 4],
        adjust: Adjust,
        /// Video layers: the file reference; `file` then holds the current frame (PNG).
        #[serde(default)]
        video: Option<VideoRef>,
    },
    Text {
        pos: [f32; 2],
        text: String,
        size: f32,
        color: [u8; 4],
        #[serde(default)]
        family: String,
        #[serde(default)]
        style: String,
        bg: Option<[u8; 4]>,
        wrap: f32,
        #[serde(default)]
        rotation: f32,
        #[serde(default)]
        blend: Blend,
        #[serde(default)]
        align: crate::doc::TextAlign,
        #[serde(default)]
        look: crate::doc::TextLook,
    },
    Shape {
        kind: ShapeKind,
        a: [f32; 2],
        b: [f32; 2],
        color: [u8; 4],
        width: f32,
        fill: Option<[u8; 4]>,
        #[serde(default)]
        rotation: f32,
    },
    Vector { offset: [f32; 2], strokes: Vec<FileStroke> },
    Audio(crate::doc::AudioLayer),
    Fx(crate::doc::FxLayer),
    Raster {
        offset: [f32; 2],
        tiles: Vec<[i32; 2]>,
        #[serde(default)]
        blend: Blend,
        /// Recorded brush strokes and the pixels from before them (`tiles_base/`).
        #[serde(default)]
        recs: Vec<crate::raster::BrushRec>,
        #[serde(default)]
        base_tiles: Option<Vec<[i32; 2]>>,
        /// Brush strokes over the pixels (file version 2).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        brush: Vec<FileBrush>,
    },
}

/// A brush stroke as kept: its points (x, y, pressure) and its brush.
#[derive(Serialize, Deserialize)]
struct FileBrush {
    pts: Vec<[f32; 3]>,
    p: crate::raster::BrushParams,
}

#[derive(Serialize, Deserialize)]
struct FileStroke {
    color: [u8; 4],
    pts: Vec<[f32; 3]>,
    #[serde(default)]
    rec: Option<crate::vector::Rec>,
}

fn c2a(c: Color32) -> [u8; 4] {
    c.to_srgba_unmultiplied()
}
fn a2c(a: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(a[0], a[1], a[2], a[3])
}
fn r2a(r: Rect) -> [f32; 4] {
    [r.min.x, r.min.y, r.max.x, r.max.y]
}
fn a2r(a: [f32; 4]) -> Rect {
    Rect::from_min_max(pos2(a[0], a[1]), pos2(a[2], a[3]))
}

pub fn save_project(doc: &Document, path: &Path) -> Result<(), String> {
    let tmp = path.with_extension("void.tmp");
    // written whole and flushed to the disk before it takes the file's name;
    // a save that fails leaves no temp file behind
    let r = write_project(doc, &tmp).and_then(|()| std::fs::rename(&tmp, path).map_err(|e| e.to_string()));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn write_project(doc: &Document, tmp: &Path) -> Result<(), String> {
    {
        let f = std::fs::File::create(tmp).map_err(|e| e.to_string())?;
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(f));
        let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut written: HashMap<u64, String> = HashMap::new();
        let mut layers = Vec::new();
        for l in &doc.layers {
            let kind = match &l.kind {
                LayerKind::Image(im) => {
                    let file = match written.get(&im.src.id) {
                        Some(f) => f.clone(),
                        None => {
                            // video frames have no file bytes: store the frame as PNG
                            let png;
                            let (bytes, ext): (&[u8], &str) = if im.src.encoded.is_empty() {
                                let mut v = Vec::new();
                                let _ = image::DynamicImage::ImageRgba8((*im.src.rgba).clone()).write_to(&mut Cursor::new(&mut v), image::ImageFormat::Png);
                                png = v;
                                (&png, "png")
                            } else {
                                (&im.src.encoded, &im.src.ext)
                            };
                            let f = format!("images/{}.{}", im.src.id, ext);
                            zip.start_file(&f, stored).map_err(|e| e.to_string())?;
                            zip.write_all(bytes).map_err(|e| e.to_string())?;
                            written.insert(im.src.id, f.clone());
                            f
                        }
                    };
                    FileKind::Image {
                        file,
                        center: [im.center.x, im.center.y],
                        scale: im.scale,
                        rotation: im.rotation,
                        crop: r2a(im.crop),
                        adjust: im.adjust,
                        video: im.video.clone(),
                    }
                }
                LayerKind::Text(t) => FileKind::Text {
                    pos: [t.pos.x, t.pos.y],
                    text: t.text.clone(),
                    size: t.size,
                    color: c2a(t.color),
                    family: t.family.clone(),
                    style: t.style.clone(),
                    bg: t.bg.map(c2a),
                    wrap: t.wrap,
                    rotation: t.rotation,
                    blend: t.blend,
                    align: t.align,
                    look: t.look,
                },
                LayerKind::Shape(s) => FileKind::Shape {
                    kind: s.kind,
                    a: [s.a.x, s.a.y],
                    b: [s.b.x, s.b.y],
                    color: c2a(s.color),
                    width: s.width,
                    fill: s.fill.map(c2a),
                    rotation: s.rotation,
                },
                LayerKind::Vector(v) => FileKind::Vector {
                    offset: [v.offset.x, v.offset.y],
                    strokes: v.strokes.iter().map(|s| FileStroke { color: c2a(s.color), pts: s.pts.clone(), rec: s.rec.clone() }).collect(),
                },
                LayerKind::Raster(r) => {
                    let mut keys = Vec::new();
                    for (&(x, y), t) in &r.tiles {
                        if t.is_empty() {
                            continue;
                        }
                        zip.start_file(format!("tiles/{}/{}_{}.raw", l.id, x, y), deflate).map_err(|e| e.to_string())?;
                        zip.write_all(&t.px).map_err(|e| e.to_string())?;
                        keys.push([x, y]);
                    }
                    let base_tiles = match &r.rec_base {
                        Some(base) => {
                            let mut bk = Vec::new();
                            for (&(x, y), t) in base {
                                if t.is_empty() {
                                    continue;
                                }
                                zip.start_file(format!("tiles_base/{}/{}_{}.raw", l.id, x, y), deflate).map_err(|e| e.to_string())?;
                                zip.write_all(&t.px).map_err(|e| e.to_string())?;
                                bk.push([x, y]);
                            }
                            Some(bk)
                        }
                        None => None,
                    };
                    let brush = r.strokes.iter().map(|s| FileBrush { pts: s.pts.clone(), p: s.p }).collect();
                    FileKind::Raster { offset: [r.offset.x, r.offset.y], tiles: keys, blend: r.blend, recs: r.recs.iter().map(|x| (**x).clone()).collect(), base_tiles, brush }
                }
                LayerKind::Audio(a) => FileKind::Audio(a.clone()),
                LayerKind::Fx(fx) => FileKind::Fx(fx.clone()),
            };
            layers.push(FileLayer { id: l.id, name: l.name.clone(), visible: l.visible, locked: l.locked, opacity: l.opacity, kind, place: l.place.clone(), anim: l.anim.clone(), mask_of: l.mask_of, mask_anchor: l.mask_anchor, mask_pose: l.mask_pose, mask_invert: l.mask_invert, mask_res: l.mask_res, group: l.group });
        }
        // the lowest version that can read it all: 3 only with layer groups (an
        // earlier one would filter past them), 2 only with brush strokes,
        // so earlier releases still open the rest
        let strokes = doc.layers.iter().any(|l| matches!(&l.kind, LayerKind::Raster(r) if !r.strokes.is_empty()));
        let version = if !doc.groups.is_empty() { 3 } else if strokes { 2 } else { 1 };
        let fd = FileDoc { version, next_id: doc.next_id, export_frame: doc.export_frame.map(r2a), layers, spaces: doc.spaces.clone(), timeline: doc.timeline.clone(), cameras: doc.cameras.clone(), groups: doc.groups.clone(), audio: Vec::new() };
        zip.start_file("doc.json", deflate).map_err(|e| e.to_string())?;
        zip.write_all(&serde_json::to_vec_pretty(&fd).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let w = zip.finish().map_err(|e| e.to_string())?;
        let f = w.into_inner().map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The project format's number, written into every file. It goes up
/// whenever a file may hold something an earlier reader cannot read (a new
/// layer kind, filter or enum value: anything serde would refuse), so that
/// reader can say the file is newer instead of failing on a field name.
/// Releases up to 1.0.1.R wrote 1 and did not check it. 2 (0.108.0): brush
/// strokes kept as strokes; a file is written as 1 when it has none. 3
/// (0.109.0): layer groups; written only with one.
pub const FILE_VERSION: u32 = 3;

/// The version a project's `doc.json` states (0 when it states none).
fn stated_version(json: &[u8]) -> u32 {
    #[derive(serde::Deserialize)]
    struct Head {
        #[serde(default)]
        version: u32,
    }
    serde_json::from_slice::<Head>(json).map_or(0, |h| h.version)
}

pub fn load_project(path: &Path) -> Result<Document, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(|e| e.to_string())?;
    // what a part may unpack to, and the whole file: a few kilobytes can
    // claim gigabytes (a damaged or made-up file)
    let mut budget: u64 = LOAD_BUDGET;
    let mut read = |name: &str| -> Result<Vec<u8>, String> {
        let e = zip.by_name(name).map_err(|e| format!("{name}: {e}"))?;
        let cap = if name == "doc.json" { 64 << 20 } else if name.starts_with("tiles") { (TILE * TILE * 4) as u64 } else { 1 << 30 };
        let mut v = Vec::new();
        e.take(cap.min(budget) + 1).read_to_end(&mut v).map_err(|e| e.to_string())?;
        if v.len() as u64 > cap.min(budget) {
            return Err(format!("{name}: {}", crate::i18n::tr("파일이 너무 큼")));
        }
        budget -= v.len() as u64;
        Ok(v)
    };
    let json = read("doc.json")?;
    // a file from a later version: said so, before its unknown parts fail
    if stated_version(&json) > FILE_VERSION {
        return Err(crate::i18n::tr("더 새 버전에서 만든 파일 · 앱 업데이트 필요").into());
    }
    let fd: FileDoc = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    let mut images: HashMap<String, ImageSource> = HashMap::new();
    let mut doc = Document { layers: Vec::new(), export_frame: fd.export_frame.map(a2r), next_id: fd.next_id, spaces: fd.spaces, timeline: fd.timeline, cameras: fd.cameras, groups: fd.groups, film: None };
    let old_audio = fd.audio;
    for fl in fd.layers {
        let kind = match fl.kind {
            FileKind::Image { file, center, scale, rotation, crop, adjust, video } => {
                let src = match images.get(&file) {
                    Some(s) => s.clone(),
                    None => {
                        let s = decode_image(read(&file)?, None)?;
                        images.insert(file, s.clone());
                        s
                    }
                };
                let mut src = src;
                if let Some(v) = &video {
                    src.logical = Some([v.info.width, v.info.height]);
                }
                LayerKind::Image(ImageLayer { src, center: pos2(center[0], center[1]), scale, rotation, crop: a2r(crop), adjust, video })
            }
            FileKind::Text { pos, text, size, color, family, style, bg, wrap, rotation, blend, align, look } => LayerKind::Text(TextLayer {
                pos: pos2(pos[0], pos[1]),
                text,
                size,
                color: a2c(color),
                family,
                style,
                bg: bg.map(a2c),
                wrap,
                rotation,
                blend,
                align,
                look,
            }),
            FileKind::Shape { kind, a, b, color, width, fill, rotation } => LayerKind::Shape(ShapeLayer {
                kind,
                a: pos2(a[0], a[1]),
                b: pos2(b[0], b[1]),
                color: a2c(color),
                width,
                fill: fill.map(a2c),
                rotation,
            }),
            FileKind::Vector { offset, strokes } => LayerKind::Vector(VectorLayer {
                offset: vec2(offset[0], offset[1]),
                strokes: strokes.into_iter().map(|s| Arc::new(VStroke::new(s.pts, a2c(s.color)).with_rec(s.rec))).collect(),
            }),
            FileKind::Raster { offset, tiles, blend, recs, base_tiles, brush } => {
                let strokes = brush.into_iter().map(|b| Arc::new(crate::brush::BStroke::new(b.pts, b.p))).collect();
                let mut r = RasterLayer { offset: vec2(offset[0], offset[1]), recs: recs.into_iter().map(Arc::new).collect(), blend, strokes, ..Default::default() };
                if let Some(bk) = base_tiles {
                    let mut base = crate::doc::TileMap::default();
                    for [x, y] in bk {
                        if base.contains_key(&(x, y)) {
                            continue;
                        }
                        let px = read(&format!("tiles_base/{}/{}_{}.raw", fl.id, x, y))?;
                        if px.len() == (TILE * TILE * 4) as usize {
                            base.insert((x, y), Arc::new(Tile { rev: next_rev(), px }));
                        }
                    }
                    r.rec_base = Some(base);
                }
                for [x, y] in tiles {
                    if r.tiles.contains_key(&(x, y)) {
                        continue;
                    }
                    let px = read(&format!("tiles/{}/{}_{}.raw", fl.id, x, y))?;
                    if px.len() == (TILE * TILE * 4) as usize {
                        r.tiles.insert((x, y), Arc::new(Tile { rev: next_rev(), px }));
                    }
                }
                LayerKind::Raster(r)
            }
            FileKind::Audio(a) => LayerKind::Audio(a),
            FileKind::Fx(fx) => LayerKind::Fx(fx),
        };
        doc.next_id = doc.next_id.max(fl.id);
        doc.layers.push(Layer { id: fl.id, name: fl.name, visible: fl.visible, locked: fl.locked, opacity: fl.opacity, kind, place: fl.place, anim: fl.anim, mask_of: fl.mask_of, mask_anchor: fl.mask_anchor, mask_pose: fl.mask_pose, mask_invert: fl.mask_invert, mask_res: fl.mask_res, group: fl.group });
    }
    clips_to_layers(&mut doc, old_audio);
    // one key per value (files before 0.97.0 held several in one)
    for l in &mut doc.layers {
        if let Some(a) = l.anim.as_mut() {
            a.split_channels();
        }
        // curves held three dials before 0.102.0: points now, and the keys
        // of those dials are dropped (they would drive 양)
        if let LayerKind::Fx(fx) = &mut l.kind {
            if fx.upgrade() {
                if let Some(a) = l.anim.as_mut() {
                    let fx_bits = crate::anim::ch::FX.iter().fold(0, |a, b| a | b);
                    for k in &mut a.keys {
                        k.ch &= !fx_bits;
                    }
                    a.keys.retain(|k| k.ch != 0);
                }
            }
        }
    }
    for c in &mut doc.cameras {
        c.anim.split_channels();
    }
    crate::persp::to_eye_level(&mut doc);
    sanitize(&mut doc);
    Ok(doc)
}

/// The most a project may unpack to when opened.
const LOAD_BUDGET: u64 = 8 << 30;

/// Values a damaged or made-up file could hold that the rest of the program
/// does not expect: brought into range, or dropped.
fn sanitize(doc: &mut Document) {
    let fin = |v: f64, lo: f64, hi: f64, or: f64| if v.is_finite() { v.clamp(lo, hi) } else { or };
    let tl = &mut doc.timeline;
    tl.fps = fin(tl.fps, 1.0, 240.0, 30.0);
    tl.duration = fin(tl.duration, 0.1, 24.0 * 3600.0, 10.0);
    // one layer per id
    let mut seen = std::collections::HashSet::new();
    doc.layers.retain(|l| seen.insert(l.id));
    // and one group
    let mut seen = std::collections::HashSet::new();
    doc.groups.retain(|g| seen.insert(g.id));
    let fix_anim = |a: &mut crate::anim::Anim| {
        a.keys.retain(|k| k.t.is_finite());
        a.keys.sort_by(|x, y| x.t.total_cmp(&y.t));
        a.video_start = fin(a.video_start, -1e7, 1e7, 0.0);
        if a.span.is_some_and(|[s, e]| !s.is_finite() || !e.is_finite()) {
            a.span = None;
        }
    };
    for l in &mut doc.layers {
        if let Some(a) = l.anim.as_mut() {
            fix_anim(a);
        }
        if let LayerKind::Image(im) = &mut l.kind {
            if !(im.scale.is_finite() && im.scale > 0.0) {
                im.scale = 1.0;
            }
            // a video of no size, or of more than 16384 a side, stays a still
            if im.video.as_ref().is_some_and(|v| v.info.width == 0 || v.info.height == 0 || v.info.width > 16384 || v.info.height > 16384) {
                im.video = None;
            }
            if let Some(v) = im.video.as_mut() {
                v.speed = fin(v.speed, 0.01, 100.0, 1.0);
                v.time = fin(v.time, 0.0, 1e7, 0.0);
                v.info.fps = fin(v.info.fps, 0.1, 1000.0, 30.0);
                v.info.duration = fin(v.info.duration, 0.0, 1e7, 0.0);
            }
        }
    }
    for c in &mut doc.cameras {
        fix_anim(&mut c.anim);
    }
    // new ids start past every id the file uses
    let most = doc.layers.iter().map(|l| l.id).chain(doc.spaces.iter().map(|s| s.id)).chain(doc.spaces.iter().flat_map(|s| s.walls.iter().map(|w| w.id))).chain(doc.cameras.iter().map(|c| c.id)).chain(doc.groups.iter().map(|g| g.id)).max().unwrap_or(0);
    doc.next_id = doc.next_id.max(most);
    // files before 0.109.0 can hold a mask away from its layer
    doc.tidy();
}

/// Sound clips of older files become sound layers: same time, trim, volume and
/// keys; their gizmos stand in a column left of the content.
fn clips_to_layers(doc: &mut Document, clips: Vec<crate::anim::AudioClip>) {
    if clips.is_empty() {
        return;
    }
    let content = doc.layers.iter().filter_map(|l| l.bounds()).reduce(|a, b| a.union(b)).unwrap_or(Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::ZERO));
    let size = crate::doc::AudioLayer::SIZE;
    for (i, c) in clips.into_iter().enumerate() {
        let pos = pos2(content.min.x - size * 1.5, content.min.y + size * 0.5 + i as f32 * size * 1.5);
        let kind = LayerKind::Audio(crate::doc::AudioLayer { path: c.path, pos, len: 0.0, volume: c.gain, mute: c.mute });
        let mut anim = c.anim;
        anim.span = Some([c.start, c.start + c.len]);
        anim.video_start = c.offset;
        let id = doc.new_id();
        doc.layers.push(Layer { id, name: c.name, visible: true, locked: false, opacity: 1.0, kind, place: None, anim: Some(anim), mask_of: None, mask_anchor: None, mask_pose: None, mask_invert: false, mask_res: 1.0, group: None });
    }
}

#[cfg(test)]
mod video_tests {
    use super::*;

    #[test]
    fn video_layer_round_trips() {
        let info = crate::video::VideoInfo { width: 1920, height: 1080, fps: 30.0, duration: 8.0, audio: true, codec: "h264".into(), alpha: false };
        // a preview-sized frame without file bytes, as video frames are
        let src = ImageSource { id: next_rev(), rgba: Arc::new(image::RgbaImage::new(96, 54)), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([1920, 1080]), nv12: None };
        let mut im = ImageLayer::new(src, pos2(10.0, 20.0));
        im.video = Some(VideoRef { path: "C:/v/clip.mp4".into(), info: info.clone(), time: 2.5, speed: 2.0, looping: true, mute: false, volume: 1.0, slot: 1 });
        assert_eq!(im.crop.size(), vec2(1920.0, 1080.0));
        let mut doc = Document::default();
        doc.insert("v".into(), LayerKind::Image(im), None);
        let path = std::env::temp_dir().join("dv_video_roundtrip.void");
        save_project(&doc, &path).unwrap();
        let back = load_project(&path).unwrap();
        let LayerKind::Image(b) = &back.layers[0].kind else { panic!() };
        let v = b.video.as_ref().unwrap();
        assert_eq!((v.path.as_str(), v.time, v.speed, v.looping), ("C:/v/clip.mp4", 2.5, 2.0, true));
        assert_eq!(v.info, info);
        assert_eq!(b.src.size(), vec2(1920.0, 1080.0));
        assert_eq!(b.src.rgba.dimensions(), (96, 54));
    }

    /// Brush strokes are saved as strokes and come back the same; a file
    /// with them states version 2, one without them 1 (earlier releases still
    /// open it).
    #[test]
    fn brush_strokes_round_trip() {
        use crate::raster::{BrushParams, RasterLayer};
        let p = BrushParams { color: Color32::from_rgb(10, 200, 30), radius: 7.5, opacity: 0.6, hardness: 0.3, pressure_size: true, pressure_opacity: false, erase: false };
        let mut r = RasterLayer { offset: vec2(5.0, -3.0), ..Default::default() };
        r.fill_rect(egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(20.0, 20.0)), true);
        let pts = vec![[1.0, 2.0, 0.5], [30.0, 4.0, 1.0], [60.0, -9.0, 0.25]];
        r.strokes.push(Arc::new(crate::brush::BStroke::new(pts.clone(), p)));
        r.strokes.push(Arc::new(crate::brush::BStroke::new(vec![[3.0, 3.0, 1.0]], BrushParams { erase: true, ..p })));
        let mut doc = Document::default();
        doc.insert("b".into(), LayerKind::Raster(r), None);
        let path = std::env::temp_dir().join(format!("dv_brush_roundtrip_{}.void", std::process::id()));
        save_project(&doc, &path).unwrap();
        let json = {
            let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            let mut s = String::new();
            zip.by_name("doc.json").unwrap().read_to_string(&mut s).unwrap();
            s
        };
        assert_eq!(stated_version(json.as_bytes()), 2);
        let back = load_project(&path).unwrap();
        let LayerKind::Raster(b) = &back.layers[0].kind else { panic!() };
        assert_eq!(b.strokes.len(), 2);
        assert_eq!(b.strokes[0].pts, pts);
        assert_eq!(b.strokes[0].key, doc_stroke_key(&doc, 0));
        assert!(b.strokes[1].p.erase && !b.tiles.is_empty());
        // without strokes: version 1
        let LayerKind::Raster(r) = &mut doc.layers[0].kind else { panic!() };
        r.strokes.clear();
        save_project(&doc, &path).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut s = String::new();
        zip.by_name("doc.json").unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(stated_version(s.as_bytes()), 1);
        drop(zip);
        let _ = std::fs::remove_file(&path);
    }

    fn doc_stroke_key(doc: &Document, i: usize) -> u64 {
        let LayerKind::Raster(r) = &doc.layers[0].kind else { panic!() };
        r.strokes[i].key
    }

    #[test]
    fn recordings_round_trip() {
        use crate::raster::{BrushParams, BrushRec, RasterLayer, RasterStroke};
        let params = BrushParams { color: Color32::RED, radius: 4.0, opacity: 1.0, hardness: 1.0, pressure_size: false, pressure_opacity: false, erase: false };
        let mut r = RasterLayer { rec_base: Some(Default::default()), ..Default::default() };
        let pts = vec![[10.0, 10.0, 1.0], [40.0, 10.0, 1.0]];
        let mut st = RasterStroke::new(params);
        for p in &pts {
            st.add_point(&mut r, pos2(p[0], p[1]), p[2]);
        }
        st.finish(&mut r);
        r.recs.push(Arc::new(BrushRec { start: 1.5, params, pts, times: vec![0.0, 0.4] }));
        let mut doc = Document::default();
        doc.insert("b".into(), LayerKind::Raster(r), None);
        let v = VStroke::timed(vec![[0.0, 0.0, 1.0], [5.0, 0.0, 1.0]], vec![0.0, 0.3], Color32::WHITE, 2.0);
        doc.insert("p".into(), LayerKind::Vector(VectorLayer { offset: vec2(0.0, 0.0), strokes: vec![Arc::new(v)] }), None);
        let path = std::env::temp_dir().join("dv_rec_roundtrip.void");
        save_project(&doc, &path).unwrap();
        let back = load_project(&path).unwrap();
        let LayerKind::Raster(br) = &back.layers[0].kind else { panic!() };
        assert_eq!((br.recs.len(), br.recs[0].start, br.recs[0].times.clone()), (1, 1.5, vec![0.0, 0.4]));
        assert!(br.rec_base.is_some());
        let LayerKind::Vector(bv) = &back.layers[1].kind else { panic!() };
        assert_eq!(bv.strokes[0].rec.as_ref().unwrap().times, vec![0.0, 0.3]);
    }

    /// An FX layer keeps its filter, values, blend and keys through a save,
    /// and its keyed value plays back.
    #[test]
    fn fx_layer_roundtrip() {
        use crate::doc::{Filter, FxLayer};
        let mut doc = Document::default();
        let id = doc.insert("fx".into(), LayerKind::Fx(FxLayer { v: [0.2, -0.3, 0.0, 0.0], blend: Some(Blend::Multiply), ..FxLayer::new(Filter::BrightContrast) }), None);
        let mut an = crate::anim::Anim::default();
        for (t, b) in [(0.0, 0.0f32), (2.0, 0.8)] {
            let mut k = crate::anim::key_of(doc.get(id).unwrap(), t);
            k.ch = crate::anim::ch::FX[0];
            k.fx[0] = b;
            an.keys.push(k);
        }
        doc.get_mut(id).unwrap().anim = Some(an);
        let path = std::env::temp_dir().join("dv_fx_roundtrip.void");
        save_project(&doc, &path).unwrap();
        let mut back = load_project(&path).unwrap();
        let LayerKind::Fx(fx) = &back.layers[0].kind else { panic!() };
        assert_eq!((fx.filter, fx.v, fx.blend), (Filter::BrightContrast, [0.2, -0.3, 0.0, 0.0], Some(Blend::Multiply)));
        back.timeline.on = true;
        back.timeline.time = 1.0;
        crate::anim::evaluate(&mut back);
        let LayerKind::Fx(fx) = &back.layers[0].kind else { panic!() };
        assert!((fx.v[0] - 0.4).abs() < 1e-3 && (fx.v[1] + 0.3).abs() < 1e-6, "{:?}", fx.v);
    }

    /// Groups come back with their layers, name, eye and fold; only a file
    /// with one states version 3.
    #[test]
    fn groups_roundtrip() {
        let mut doc = Document::default();
        let a = doc.insert("a".into(), LayerKind::Vector(Default::default()), None);
        let b = doc.insert("b".into(), LayerKind::Vector(Default::default()), None);
        let path = std::env::temp_dir().join("dv_groups_roundtrip.void");
        let version = || {
            let mut z = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            let mut v = Vec::new();
            z.by_name("doc.json").unwrap().read_to_end(&mut v).unwrap();
            stated_version(&v)
        };
        save_project(&doc, &path).unwrap();
        assert_eq!(version(), 1);
        let g = doc.group_layers(&[a], "g".into()).unwrap();
        (doc.groups[0].visible, doc.groups[0].open) = (false, false);
        save_project(&doc, &path).unwrap();
        assert_eq!(version(), 3);
        let back = load_project(&path).unwrap();
        assert_eq!((back.groups.len(), back.groups[0].name.as_str(), back.groups[0].visible, back.groups[0].open), (1, "g", false, false));
        assert_eq!((back.get(a).unwrap().group, back.get(b).unwrap().group), (Some(g), None));
        assert!(!back.shows(back.get(a).unwrap()) && back.shows(back.get(b).unwrap()));
        assert!(back.next_id >= g);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn old_sound_clips_become_sound_layers() {
        let mut doc = Document::default();
        let mut clip = crate::anim::AudioClip { id: 7, name: "bgm".into(), path: "bgm.wav".into(), start: 2.0, offset: 1.5, len: 3.0, gain: 0.5, mute: false, anim: Default::default() };
        clip.anim.keys.push(crate::anim::Key { t: 2.5, center: [0.0; 2], ext: [0.0; 2], rot: 0.0, opacity: 1.0, place: None, ease: Default::default(), follow: None, ch: crate::anim::ch::VOL, vol: 0.25, fx: [0.0; 4] });
        clips_to_layers(&mut doc, vec![clip]);
        let l = &doc.layers[0];
        let an = l.anim.as_ref().unwrap();
        assert_eq!(an.span, Some([2.0, 5.0]));
        assert_eq!(an.video_start, 1.5);
        assert_eq!(an.keys.len(), 1);
        assert!(matches!(&l.kind, LayerKind::Audio(a) if a.volume == 0.5 && a.path == "bgm.wav"));
        assert_eq!(l.name, "bgm");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save that cannot finish leaves no temp file, and a good one none either.
    #[test]
    fn a_save_leaves_no_temp_file() {
        let dir = std::env::temp_dir().join(format!("dv_save_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.void");
        save_project(&Document::default(), &p).unwrap();
        assert!(p.is_file() && !p.with_extension("void.tmp").exists());
        // the target is a folder: the rename fails
        let bad = dir.join("b.void");
        std::fs::create_dir_all(bad.join("x")).unwrap();
        assert!(save_project(&Document::default(), &bad).is_err());
        assert!(!bad.with_extension("void.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The version a file states is read whatever else it holds, so a newer
    /// file can be told apart before its unknown parts fail to parse.
    #[test]
    fn the_stated_version_is_read_from_any_file() {
        assert_eq!(stated_version(br#"{"version":3,"layers":[{"kind":{"SomethingNew":{}}}]}"#), 3);
        assert_eq!(stated_version(br#"{"layers":[]}"#), 0);
        assert_eq!(stated_version(b"not json"), 0);
        assert!(stated_version(format!(r#"{{"version":{FILE_VERSION}}}"#).as_bytes()) <= FILE_VERSION);
    }
}
