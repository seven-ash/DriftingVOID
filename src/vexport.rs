// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Ash (seven-ash). Additional terms (AGPL-3.0 section 7): see NOTICE.

//! Video export (notes/VIDEO.md, V4): renders the document over a time range and
//! pipes the frames into ffmpeg, on a worker thread with progress and cancel.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use egui::{Color32, Rect, vec2};
use serde::{Deserialize, Serialize};

use crate::doc::{Document, ImageSource, LayerId, LayerKind, next_rev};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
    ProRes,
    Vp9,
    Gif,
    Png,
}

impl Codec {
    pub const ALL: [Codec; 7] = [Codec::H264, Codec::Hevc, Codec::Av1, Codec::ProRes, Codec::Vp9, Codec::Gif, Codec::Png];

    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264 (mp4)",
            Codec::Hevc => "H.265/HEVC (mp4)",
            Codec::Av1 => "AV1 (mp4)",
            Codec::ProRes => crate::i18n::tr("ProRes 4444 (mov, 투명)"),
            Codec::Vp9 => crate::i18n::tr("VP9 (webm, 투명)"),
            Codec::Gif => "GIF",
            Codec::Png => crate::i18n::tr("PNG 연속 이미지 (투명)"),
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Codec::H264 | Codec::Hevc | Codec::Av1 => "mp4",
            Codec::ProRes => "mov",
            Codec::Vp9 => "webm",
            Codec::Gif => "gif",
            Codec::Png => "png",
        }
    }

    pub fn alpha(self) -> bool {
        matches!(self, Codec::ProRes | Codec::Vp9 | Codec::Png)
    }

    pub fn audio(self) -> bool {
        !matches!(self, Codec::Gif | Codec::Png)
    }

    /// Uses a quality number (CRF-like, lower is better).
    pub fn has_quality(self) -> bool {
        matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9)
    }

    pub fn has_gpu(self) -> bool {
        matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1)
    }

    /// Frames go to the encoder as NV12 made on the GPU (opaque 4:2:0 codecs).
    pub fn nv12(self) -> bool {
        matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1)
    }

    /// Needs even width and height (4:2:0).
    pub fn even(self) -> bool {
        matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::Vp9)
    }

    fn args(self, quality: u8, mbps: Option<f64>, gpu: bool) -> Vec<String> {
        let q = quality.to_string();
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let mut a = match (self, gpu) {
            (Codec::H264, false) => v(&["-c:v", "libx264", "-preset", "medium", "-pix_fmt", "yuv420p"]),
            (Codec::H264, true) => v(&["-c:v", "h264_nvenc", "-preset", "p5", "-pix_fmt", "nv12"]),
            (Codec::Hevc, false) => v(&["-c:v", "libx265", "-preset", "medium", "-pix_fmt", "yuv420p", "-tag:v", "hvc1"]),
            (Codec::Hevc, true) => v(&["-c:v", "hevc_nvenc", "-preset", "p5", "-pix_fmt", "nv12", "-tag:v", "hvc1"]),
            (Codec::Av1, false) => v(&["-c:v", "libsvtav1", "-preset", "8", "-pix_fmt", "yuv420p"]),
            (Codec::Av1, true) => v(&["-c:v", "av1_nvenc", "-preset", "p5", "-pix_fmt", "nv12"]),
            (Codec::ProRes, _) => v(&["-c:v", "prores_ks", "-profile:v", "4", "-pix_fmt", "yuva444p10le"]),
            (Codec::Vp9, _) => v(&["-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p", "-row-mt", "1", "-deadline", "good", "-cpu-used", "4"]),
            (Codec::Gif, _) => v(&["-vf", "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer", "-loop", "0"]),
            (Codec::Png, _) => Vec::new(),
        };
        if self.has_quality() {
            match mbps {
                Some(m) => a.extend(v(&["-b:v", &format!("{m}M")])),
                None if gpu => a.extend(v(&["-cq", &q, "-b:v", "0"])),
                None if self == Codec::Vp9 => a.extend(v(&["-crf", &q, "-b:v", "0"])),
                None => a.extend(v(&["-crf", &q])),
            }
        }
        if self.nv12() {
            // what the frames are (BT.709, limited range), written into the file
            a.extend(v(&["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"]));
        }
        if matches!(self, Codec::H264 | Codec::Hevc | Codec::Av1 | Codec::ProRes) {
            a.extend(v(&["-movflags", "+faststart"]));
        }
        a
    }

    fn audio_args(self) -> Vec<String> {
        match self {
            Codec::Vp9 => vec!["-c:a".into(), "libopus".into(), "-b:a".into(), "160k".into()],
            _ => vec!["-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()],
        }
    }
}

/// What the video films: a canvas camera (moving with its keys) or a fixed rect.
#[derive(Clone, Copy, Debug)]
pub enum Region {
    Camera(u64),
    Fixed(Rect),
}

pub struct Job {
    pub doc: Document,
    pub region: Region,
    pub size: (u32, u32),
    pub fps: f64,
    pub t0: f64,
    pub t1: f64,
    pub codec: Codec,
    pub quality: u8,
    pub mbps: Option<f64>,
    pub gpu: bool,
    /// None: transparent (alpha codecs) or black.
    pub bg: Option<Color32>,
    pub audio: Vec<crate::audio::Voice>,
    /// Supersampling factor (1..4).
    pub ss: u8,
    /// A file, or for PNG sequences the first file's path (`name_00001.png` …).
    pub out: PathBuf,
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub cancel: AtomicBool,
    /// Set when finished: Ok(message) or Err(reason).
    pub result: Mutex<Option<Result<String, String>>>,
}

/// Fits `r` to the aspect ratio `ar` (width / height) by growing it around its centre.
pub fn fit_aspect(r: Rect, ar: f32) -> Rect {
    let (w, h) = (r.width().max(1.0), r.height().max(1.0));
    let size = if w / h > ar { vec2(w, w / ar) } else { vec2(h * ar, h) };
    Rect::from_center_size(r.center(), size)
}

/// Output size for a region aspect, from a width or a height (even when `even`).
pub fn size_for(aspect: f32, by_width: bool, n: u32, even: bool) -> (u32, u32) {
    let round = |x: f32| {
        let x = x.round().max(2.0) as u32;
        if even { x + (x & 1) } else { x }
    };
    let n = round(n as f32);
    if by_width { (n, round(n as f32 / aspect.max(1e-3))) } else { (round(n as f32 * aspect), n) }
}

pub fn start(job: Job) -> Arc<Progress> {
    let p = Arc::new(Progress::default());
    let total = (((job.t1 - job.t0) * job.fps).ceil().max(1.0)) as u64;
    p.total.store(total, Ordering::Relaxed);
    let pr = p.clone();
    std::thread::spawn(move || {
        let r = run(&job, &pr, total);
        if let Ok(mut g) = pr.result.lock() {
            *g = Some(r);
        }
    });
    p
}

/// Sequential full-resolution frames of one video layer.
pub(crate) struct Feed {
    path: PathBuf,
    fps: f64,
    size: (u32, u32),
    player: Option<crate::video::Player>,
    /// NV12 frames (the GPU path), else RGBA.
    nv12: Option<crate::video::Player<Vec<u8>>>,
    use_nv12: bool,
    hwaccel: &'static str,
    last: f64,
    cur: Option<(f64, FeedFrame)>,
    pending: Option<(f64, FeedFrame)>,
    /// Asked for a frame; ever got one (`unread`).
    asked: bool,
    got: bool,
}

#[derive(Clone)]
enum FeedFrame {
    Rgba(Arc<image::RgbaImage>),
    Nv12(Arc<crate::doc::Nv12>),
}

/// One decoder per video layer of `doc` (NV12 when the GPU draws and the size
/// is even).
pub(crate) fn feeds_for(doc: &Document, gpu: bool) -> std::collections::HashMap<LayerId, Feed> {
    // NVDEC through CUDA on NVIDIA (measured fastest there), else ffmpeg's pick
    let hwaccel = if gpu && crate::gpu::with_gpu(|g| g.vendor) == Some(0x10de) { "cuda" } else { "auto" };
    let mut feeds = std::collections::HashMap::new();
    for l in &doc.layers {
        if let LayerKind::Image(im) = &l.kind {
            if let Some(v) = &im.video {
                // (transparent ones stay RGBA: NV12 has no alpha)
                let use_nv12 = gpu && !v.info.alpha && v.info.width % 2 == 0 && v.info.height % 2 == 0;
                feeds.insert(l.id, Feed { path: PathBuf::from(&v.path), fps: v.info.fps, size: (v.info.width, v.info.height), player: None, nv12: None, use_nv12, hwaccel, last: f64::MIN, cur: None, pending: None, asked: false, got: false });
            }
        }
    }
    feeds
}

/// `doc` as it shows at `t`: keys applied, walls synced, video layers showing
/// their frame at `t` (from `feeds`).
pub(crate) fn pose_at(doc: &Document, t: f64, feeds: &mut std::collections::HashMap<LayerId, Feed>) -> Document {
    let mut d = pose_keys(doc, t);
    fill_videos(&mut d, t, feeds, None);
    d
}

/// `doc` at `t` with keys applied and walls synced (videos still to fill).
pub(crate) fn pose_keys(doc: &Document, t: f64) -> Document {
    let mut d = doc.clone();
    d.timeline.on = true;
    d.timeline.time = t;
    crate::anim::evaluate(&mut d);
    // as the canvas does every frame: a space following a photo goes with it
    crate::persp::follow_photos(&mut d);
    crate::persp::sync_walls(&mut d);
    d
}

/// Video layers of a posed document showing their frame at `t` from `feeds`.
/// `preview`: output pixels per canvas unit of a playback cache frame; a frame
/// the video cache holds is taken instead when it has the pixels the layer
/// shows at that scale, or is the video's own size (no second decoder for
/// what is already in memory).
pub(crate) fn fill_videos(d: &mut Document, t: f64, feeds: &mut std::collections::HashMap<LayerId, Feed>, preview: Option<f32>) {
    let alive: Vec<bool> = d.layers.iter().map(|l| d.alive(l)).collect();
    for (l, alive) in d.layers.iter_mut().zip(alive) {
        if !alive {
            continue;
        }
        let anim = l.anim.clone();
        if let LayerKind::Image(im) = &mut l.kind {
            if let (Some(v), Some(feed)) = (im.video.as_ref(), feeds.get_mut(&l.id)) {
                let vt = crate::anim::clip_time(anim.as_ref(), v, t).clamp(0.0, (v.info.duration - v.info.frame_len()).max(0.0));
                if let Some(k) = preview {
                    let shown = v.info.width.max(v.info.height) as f32 * im.scale * k;
                    if let Some(f) = crate::vcache::get(&v.path, vt).filter(|f| f.size().0 >= v.info.width || f.size().0.max(f.size().1) as f32 >= shown * 0.98) {
                        im.src = f.source([v.info.width, v.info.height]);
                        crate::vcache::SCRUBS[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        continue;
                    }
                }
                match feed.frame(vt) {
                    Some(FeedFrame::Rgba(img)) => im.src = ImageSource { id: next_rev(), rgba: img, encoded: Arc::new(Vec::new()), ext: "png".into(), logical: None, nv12: None },
                    Some(FeedFrame::Nv12(f)) => im.src = ImageSource { id: next_rev(), rgba: Arc::new(image::RgbaImage::new(0, 0)), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: None, nv12: Some(f) },
                    None => {}
                }
            }
        }
    }
}

impl Feed {
    /// The video's path when it was asked for frames and never gave one (the
    /// file is gone or cannot be decoded): an export stops on it instead of
    /// filming the layer's low-resolution preview still.
    pub(crate) fn unread(&self) -> Option<&Path> {
        (self.asked && !self.got).then_some(self.path.as_path())
    }

    fn frame(&mut self, vt: f64) -> Option<FeedFrame> {
        self.asked = true;
        let f = self.frame_inner(vt);
        self.got |= f.is_some();
        f
    }

    fn frame_inner(&mut self, vt: f64) -> Option<FeedFrame> {
        let ahead = self.cur.as_ref().is_some_and(|c| vt > c.0 + 2.0);
        let none = if self.use_nv12 { self.nv12.is_none() } else { self.player.is_none() };
        if none || vt < self.last - 1e-6 || ahead {
            if self.use_nv12 {
                self.nv12 = crate::video::Player::start_nv12(&self.path, vt, self.fps, self.size, self.hwaccel).ok();
            } else {
                self.player = crate::video::Player::start(&self.path, vt, self.fps, self.size).ok();
            }
            self.cur = None;
            self.pending = None;
        }
        self.last = vt;
        let half = 0.5 / self.fps.max(1.0);
        loop {
            if self.pending.is_none() {
                let timeout = std::time::Duration::from_secs(10);
                let (w, h) = self.size;
                let got = if self.use_nv12 {
                    self.nv12.as_ref()?.rx.recv_timeout(timeout).ok().map(|(t, data)| (t, FeedFrame::Nv12(Arc::new(crate::doc::Nv12 { w, h, data }))))
                } else {
                    self.player.as_ref()?.rx.recv_timeout(timeout).ok().map(|(t, img)| (t, FeedFrame::Rgba(Arc::new(img))))
                };
                match got {
                    Some(f) => self.pending = Some(f),
                    None => break,
                }
            }
            if self.pending.as_ref().is_some_and(|(t, _)| *t <= vt + half) {
                let (t, img) = self.pending.take().unwrap();
                self.cur = Some((t, img));
            } else {
                break;
            }
        }
        self.cur.as_ref().map(|c| c.1.clone())
    }
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

/// 16-bit stereo WAV of the mixed voices over [t0, t1).
fn write_wav(path: &Path, voices: &[crate::audio::Voice], t0: f64, t1: f64) -> std::io::Result<()> {
    let rate = 48_000u32;
    // a WAV's sizes are 32-bit: about 6 hours at 48 kHz stereo
    let n = ((t1 - t0).max(0.0) * rate as f64).round();
    if !(n <= ((u32::MAX - 36) / 4) as f64) {
        return Err(std::io::Error::other("the sound is too long for a WAV"));
    }
    let n = n as u32;
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let data_len = n * 4;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * 4).to_le_bytes())?;
    f.write_all(&4u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for i in 0..n {
        let (l, r) = crate::audio::mix_at(voices, t0 + i as f64 / rate as f64);
        f.write_all(&((l * 32767.0) as i16).to_le_bytes())?;
        f.write_all(&((r * 32767.0) as i16).to_le_bytes())?;
    }
    f.flush()
}

fn run(job: &Job, pr: &Progress, total: u64) -> Result<String, String> {
    let (w, h) = job.size;
    let tools = crate::video::tools().ok_or_else(crate::video::missing)?;
    // sound first (a temp WAV the encoder muxes in)
    let wav = (job.codec.audio() && !job.audio.is_empty()).then(|| std::env::temp_dir().join(format!("dv_export_{}.wav", next_rev())));
    if let Some(p) = &wav {
        write_wav(p, &job.audio, job.t0, job.t1).map_err(|e| crate::i18n::trf("소리 준비 실패: {}", &[format!("{e}")]))?;
    }
    let cleanup = || {
        if let Some(p) = &wav {
            let _ = std::fs::remove_file(p);
        }
    };
    let mut child = None;
    let nv12 = job.codec.nv12() && w % 2 == 0 && h % 2 == 0;
    if job.codec != Codec::Png {
        let mut cmd = Command::new(&tools.ffmpeg);
        let pix = if nv12 { "nv12" } else { "rgba" };
        cmd.args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", pix]);
        if nv12 {
            cmd.args(["-colorspace", "bt709", "-color_range", "tv"]);
        }
        cmd.args(["-s", &format!("{w}x{h}"), "-r", &format!("{}", job.fps), "-i", "pipe:0"]);
        if let Some(p) = &wav {
            cmd.arg("-i").arg(p);
        }
        cmd.args(job.codec.args(job.quality, job.mbps, job.gpu));
        if wav.is_some() {
            cmd.args(job.codec.audio_args());
            cmd.arg("-shortest");
        }
        cmd.arg(crate::video::file_arg(&job.out)).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        child = Some(match no_window(&mut cmd).spawn() {
            Ok(c) => c,
            Err(e) => {
                // the sound made for it goes too
                cleanup();
                return Err(e.to_string());
            }
        });
    }
    // The encoder's messages are read as they come (its last lines are kept):
    // left in the pipe they fill it, the encoder blocks writing the next one,
    // stops reading frames, and the export hangs.
    let enc_log: Arc<std::sync::Mutex<String>> = Default::default();
    let mut enc_reader = child.as_mut().and_then(|c| c.stderr.take()).map(|e| {
        let log = enc_log.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut r = std::io::BufReader::new(e);
            let mut line = Vec::new();
            loop {
                line.clear();
                match r.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Ok(mut g) = log.lock() {
                            if g.len() > 16_000 {
                                let cut = g.len() - 8_000;
                                let cut = (cut..g.len()).find(|i| g.is_char_boundary(*i)).unwrap_or(0);
                                g.drain(..cut);
                            }
                            g.push_str(&String::from_utf8_lossy(&line));
                        }
                    }
                }
            }
        })
    });
    let enc_last = {
        let log = enc_log.clone();
        move || log.lock().map(|g| g.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()).unwrap_or_default()
    };
    let gpu_render = crate::gpu::with_gpu(|_| ()).is_some();
    // video layers: one sequential decoder each
    let mut feeds = feeds_for(&job.doc, gpu_render);
    let png_base = job.out.with_extension("");
    let fail = |child: &mut Option<std::process::Child>, msg: String| {
        if let Some(c) = child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
            // cancelled or failed: no half-made video is left
            let _ = std::fs::remove_file(&job.out);
        }
        cleanup();
        // what the GPU kept for this export goes, as at its end
        crate::gpu::end_job();
        Err(msg)
    };
    // Frames go to a writer thread that converts them and feeds the encoder (or
    // saves PNGs), so the next frame renders meanwhile. Two frames may wait.
    let (tx, rx) = std::sync::mpsc::sync_channel::<(u64, crate::gpu::Frame)>(2);
    let mut stdin = child.as_mut().and_then(|c| c.stdin.take());
    let png_out = png_base.clone();
    let writer = std::thread::spawn(move || -> Result<f64, String> {
        let mut spent = 0.0;
        for (i, frame) in rx {
            let t = std::time::Instant::now();
            let pm = match frame {
                crate::gpu::Frame::Nv12(data, fw, fh) if (fw, fh) == (w, h) => {
                    // made on the GPU: straight to the encoder
                    stdin.as_mut().ok_or("pipe")?.write_all(&data).map_err(|_| "pipe".to_string())?;
                    spent += t.elapsed().as_secs_f64();
                    continue;
                }
                crate::gpu::Frame::Nv12(..) => return Err(crate::i18n::tr("프레임 크기 오류").into()),
                crate::gpu::Frame::Rgba(pm) => pm,
            };
            if nv12 {
                // drawn by the CPU: converted here, as the GPU would
                let pm = if (pm.width(), pm.height()) == (w, h) {
                    pm
                } else {
                    let rgba = image::imageops::resize(&crate::export::to_rgba(&pm), w, h, image::imageops::FilterType::Triangle);
                    let mut q = tiny_skia::Pixmap::new(w, h).ok_or(crate::i18n::tr("크기 오류"))?;
                    for (d, s) in q.pixels_mut().iter_mut().zip(rgba.pixels()) {
                        *d = tiny_skia::ColorU8::from_rgba(s[0], s[1], s[2], s[3]).premultiply();
                    }
                    q
                };
                stdin.as_mut().ok_or("pipe")?.write_all(&crate::gpu::nv12_of(&pm)).map_err(|_| "pipe".to_string())?;
                spent += t.elapsed().as_secs_f64();
                continue;
            }
            let mut rgba = crate::export::to_rgba(&pm);
            if rgba.dimensions() != (w, h) {
                rgba = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
            }
            match stdin.as_mut() {
                Some(si) => si.write_all(rgba.as_raw()).map_err(|_| "pipe".to_string())?,
                None => {
                    let p = PathBuf::from(format!("{}_{:05}.png", png_out.display(), i + 1));
                    rgba.save(&p).map_err(|e| e.to_string())?;
                }
            }
            spent += t.elapsed().as_secs_f64();
        }
        // closing the encoder's input ends the video
        drop(stdin);
        Ok(spent)
    });
    let encoder_err = {
        let enc_last = enc_last.clone();
        move |child: &mut Option<std::process::Child>| {
            // it has quit (its input broke): its last words arrive in a moment
            if let Some(c) = child.as_mut() {
                for _ in 0..40 {
                    if !matches!(c.try_wait(), Ok(None)) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            crate::i18n::trf("인코더 중단: {}", &[enc_last()])
        }
    };
    // DV_TIMING=1: time spent per stage, printed at the end (prepare, render; the
    // writer thread's convert + write overlap the rendering)
    let timing = std::env::var_os("DV_TIMING").is_some();
    // flattened 3D layers kept across frames (re-made only when they change)
    let flat = Arc::new(crate::export::FlatCache::default());
    crate::gpu::end_job();
    if timing {
        eprintln!("export renderer: {}", crate::gpu::with_gpu(|g| g.adapter.clone()).unwrap_or_else(|| "CPU".into()));
    }
    let mut tm = [0f64; 2];
    let mut in_flight: std::collections::VecDeque<(u64, crate::gpu::Pending)> = Default::default();
    let mut frames: std::collections::VecDeque<(u64, crate::gpu::Frame)> = Default::default();
    let mut done_cpu: Vec<(u64, crate::gpu::Frame)> = Vec::new();
    let mut clock = std::time::Instant::now();
    let mut lap = |k: usize, clock: &mut std::time::Instant| {
        tm[k] += clock.elapsed().as_secs_f64();
        *clock = std::time::Instant::now();
    };
    for i in 0..total {
        if pr.cancel.load(Ordering::Relaxed) {
            // the encoder goes first: the writer may be blocked on its pipe
            // (a slow encoder, a GIF's palette pass), and joining it first
            // waited for ever
            if let Some(c) = child.as_mut() {
                let _ = c.kill();
            }
            drop(tx);
            let _ = writer.join();
            return fail(&mut child, crate::i18n::tr("취소됨").into());
        }
        let t = job.t0 + i as f64 / job.fps;
        // video frames at full resolution
        let mut d = pose_at(&job.doc, t, &mut feeds);
        if let Some(p) = feeds.values().find_map(|f| f.unread()) {
            let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().to_string());
            if let Some(c) = child.as_mut() {
                let _ = c.kill();
            }
            drop(tx);
            let _ = writer.join();
            return fail(&mut child, crate::i18n::trf("영상 파일을 읽을 수 없음: {}", &[name]));
        }
        let (region, rot) = match job.region {
            Region::Camera(id) => match d.cameras.iter().find(|c| c.id == id) {
                Some(c) => (c.rect, c.rot),
                None => return fail(&mut child, crate::i18n::tr("카메라 없음").into()),
            },
            Region::Fixed(r) => (r, 0.0),
        };
        // vignette and colour fringes centre on what is filmed
        d.film = Some(match job.region {
            Region::Camera(id) => crate::doc::Film::Camera(id),
            Region::Fixed(r) => crate::doc::Film::Fixed(r),
        });
        let r = fit_aspect(region, w as f32 / h as f32);
        let scale = w as f32 / r.width();
        let size = vec2(w as f32 / scale, h as f32 / scale);
        let bg = if job.codec.alpha() { job.bg } else { Some(job.bg.unwrap_or(Color32::BLACK)) };
        lap(0, &mut clock);
        flat.sweep();
        // on the GPU (layers kept across frames, up to two frames in flight: this
        // one is prepared while the GPU draws the one before), else on the CPU
        let submitted = if gpu_render { crate::gpu::with_gpu(|g| g.submit(&d, r.center(), size, rot, scale, bg, job.ss, nv12)) } else { None };
        // the CPU renderer draws no FX layers: the export stops with the reason
        if d.has_fx() && !matches!(submitted, Some(Ok(_))) {
            let why = match &submitted {
                Some(Err(e)) => e.clone(),
                _ => crate::i18n::tr("GPU 사용 불가").to_string(),
            };
            return fail(&mut child, crate::gpu::fx_needs_gpu(&why));
        }
        let queued = submitted.and_then(|r| r.ok());
        let mut ready = Vec::new();
        match queued {
            Some(p) => {
                in_flight.push_back((i, p));
                if in_flight.len() > 1 {
                    ready.push(in_flight.pop_front().unwrap());
                }
            }
            None => {
                // the CPU: whatever is in flight goes first, in order
                ready.extend(in_flight.drain(..));
                let pm = match crate::export::with_frame_cache(&flat, || crate::export::render_ss(&d, r.center(), size, rot, scale, bg, job.ss)) {
                    Ok(pm) => pm,
                    Err(e) => return fail(&mut child, e),
                };
                done_cpu.push((i, crate::gpu::Frame::Rgba(pm)));
            }
        }
        for (j, p) in ready {
            match crate::gpu::with_gpu(|g| g.finish(p)) {
                Some(Ok(f)) => frames.push_back((j, f)),
                Some(Err(e)) => return fail(&mut child, e),
                None => return fail(&mut child, crate::i18n::tr("GPU 오류").into()),
            }
        }
        frames.extend(done_cpu.drain(..));
        lap(1, &mut clock);
        while let Some((j, f)) = frames.pop_front() {
            if tx.send((j, f)).is_err() {
                // the writer stopped: the encoder quit, or a PNG could not be saved
                let msg = match writer.join() {
                    Ok(Err(e)) if e != "pipe" => e,
                    _ => encoder_err(&mut child),
                };
                return fail(&mut child, msg);
            }
            pr.done.store(j + 1, Ordering::Relaxed);
        }
    }
    // the last frames still on the GPU
    for (j, p) in in_flight.drain(..) {
        let f = match crate::gpu::with_gpu(|g| g.finish(p)) {
            Some(Ok(f)) => f,
            Some(Err(e)) => return fail(&mut child, e),
            None => return fail(&mut child, crate::i18n::tr("GPU 오류").into()),
        };
        if tx.send((j, f)).is_err() {
            let msg = match writer.join() {
                Ok(Err(e)) if e != "pipe" => e,
                _ => encoder_err(&mut child),
            };
            return fail(&mut child, msg);
        }
        pr.done.store(j + 1, Ordering::Relaxed);
    }
    drop(tx);
    crate::gpu::end_job();
    let spent = match writer.join() {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let msg = if e == "pipe" { encoder_err(&mut child) } else { e };
            return fail(&mut child, msg);
        }
        Err(_) => return fail(&mut child, crate::i18n::tr("내보내기 스레드 오류").into()),
    };
    if timing {
        eprintln!("export timing (s): prepare {:.2} render {:.2} (convert + write {:.2}, overlapped) for {total} frames", tm[0], tm[1], spent);
        let g = crate::gpu::take_stats();
        if g.iter().any(|x| *x > 0.0) {
            eprintln!("  GPU path (ms): scene + flatten {:.0}, rasterize {:.0}, encode GPU work {:.0}, wait + read back {:.0}; NV12 {nv12}", g[0], g[1], g[2], g[3]);
        }
    }
    if let Some(mut c) = child {
        drop(c.stdin.take());
        let status = c.wait().map_err(|e| e.to_string())?;
        if let Some(h) = enc_reader.take() {
            let _ = h.join();
        }
        cleanup();
        if !status.success() {
            return Err(crate::i18n::trf("인코딩 실패: {}", &[enc_last()]));
        }
    } else {
        cleanup();
    }
    Ok(crate::i18n::trf("영상 내보냄: {} ({}×{}, {}프레임)", &[format!("{}", job.out.file_name().and_then(|n| n.to_str()).unwrap_or("")), format!("{w}"), format!("{h}"), format!("{total}")]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{ShapeKind, ShapeLayer};
    use egui::pos2;

    /// A space following a photo goes with it in an export pose, as on the
    /// canvas (before 0.104.1: `pose_keys` left it where it was).
    #[test]
    fn export_pose_moves_a_space_with_its_photo() {
        use crate::doc::{ImageLayer, ImageSource, LayerKind, next_rev};
        let mut doc = Document::default();
        let src = ImageSource { id: next_rev(), rgba: Arc::new(image::RgbaImage::new(200, 100)), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: None, nv12: None };
        let pid = doc.insert("p".into(), LayerKind::Image(ImageLayer::new(src, pos2(100.0, 50.0))), None);
        let mut sp = crate::persp::Space::new(1, "s".into(), Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 100.0)));
        sp.follow = Some(crate::persp::SpaceFollow { layer: pid, last: [100.0, 50.0, 1.0, 0.0] });
        doc.spaces.push(sp);
        // the photo has moved since the space last followed it
        if let Some(LayerKind::Image(im)) = doc.get_mut(pid).map(|l| &mut l.kind) {
            im.center = pos2(400.0, 50.0);
        }
        let d = pose_keys(&doc, 0.0);
        assert!((d.spaces[0].frame.center().x - 400.0).abs() < 0.5, "space at {:?}", d.spaces[0].frame);
    }

    /// A video whose file is gone gives no frame, and the feed says so (the
    /// export stops on it; before 0.104.5 it filmed the preview still).
    #[test]
    fn a_feed_without_its_file_is_unread() {
        let mut f = Feed { path: PathBuf::from("Z:/no/such/clip.mp4"), fps: 30.0, size: (64, 48), player: None, nv12: None, use_nv12: false, hwaccel: "auto", last: f64::MIN, cur: None, pending: None, asked: false, got: false };
        assert!(f.unread().is_none(), "not asked yet");
        assert!(f.frame(1.0).is_none());
        assert_eq!(f.unread(), Some(Path::new("Z:/no/such/clip.mp4")));
    }

    #[test]
    fn sizes_and_aspect() {
        assert_eq!(size_for(16.0 / 9.0, true, 1920, true), (1920, 1080));
        assert_eq!(size_for(16.0 / 9.0, false, 1080, true), (1920, 1080));
        assert_eq!(size_for(1.0, true, 1081, true), (1082, 1082));
        let r = fit_aspect(Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0)), 2.0);
        assert_eq!((r.width(), r.height(), r.center()), (200.0, 100.0, pos2(50.0, 50.0)));
    }

    /// A moving rectangle exported to H.264 with sound (skipped without ffmpeg).
    #[test]
    fn exports_an_mp4() {
        let Some(t) = crate::video::tools() else { return };
        let mut doc = Document::default();
        let id = doc.insert(
            "s".into(),
            LayerKind::Shape(ShapeLayer { kind: ShapeKind::Rect, a: pos2(0.0, 0.0), b: pos2(40.0, 40.0), color: Color32::RED, width: 0.0, fill: Some(Color32::RED), rotation: 0.0 }),
            None,
        );
        let l = doc.get_mut(id).unwrap();
        let k0 = crate::anim::key_of(l, 0.0);
        let mut k1 = k0;
        k1.t = 1.0;
        k1.center[0] += 100.0;
        l.anim = Some(crate::anim::Anim { keys: vec![k0, k1], ..Default::default() });
        let tone = Arc::new(crate::audio::AudioData::from_samples(48_000, (0..96_000).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.3).collect()));
        let voice = crate::audio::Voice { data: tone, t0: 0.0, src0: 0.0, speed: 1.0, span: (0.0, 10.0), gain: 1.0, env: None, wrap: None };
        let out = std::env::temp_dir().join("dv_export_test.mp4");
        let _ = std::fs::remove_file(&out);
        let job = Job {
            doc,
            region: Region::Fixed(Rect::from_min_max(pos2(-20.0, -20.0), pos2(180.0, 80.0))),
            size: (320, 160),
            fps: 25.0,
            t0: 0.0,
            t1: 1.0,
            codec: Codec::H264,
            quality: 23,
            mbps: None,
            gpu: false,
            bg: Some(Color32::WHITE),
            audio: vec![voice],
            ss: 1,
            out: out.clone(),
        };
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let r = p.result.lock().unwrap().take().unwrap();
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(p.done.load(Ordering::Relaxed), 25);
        let info = crate::video::probe(&out).unwrap();
        assert_eq!((info.width, info.height), (320, 160));
        assert!(info.audio);
        assert!((info.duration - 1.0).abs() < 0.1, "{}", info.duration);
        let _ = t;
    }

    /// A video layer in the export: frames come from its own decoder (skipped
    /// without ffmpeg).
    #[test]
    fn exports_a_video_layer_as_png_frames() {
        let Some(t) = crate::video::tools() else { return };
        let dir = std::env::temp_dir().join("dv_vexport_png");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("src.mp4");
        let mut c = Command::new(&t.ffmpeg);
        c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "color=c=red:size=64x32:rate=10:duration=1,format=yuv420p"]).arg(&clip);
        assert!(c.status().is_ok_and(|s| s.success()));
        let info = crate::video::probe(&clip).unwrap();
        let src = ImageSource { id: next_rev(), rgba: Arc::new(image::RgbaImage::new(64, 32)), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([64, 32]), nv12: None };
        let mut im = crate::doc::ImageLayer::new(src, egui::pos2(0.0, 0.0));
        im.video = Some(crate::doc::VideoRef { path: clip.to_string_lossy().into(), info, time: 0.0, speed: 1.0, looping: false, mute: false, volume: 1.0, slot: 1 });
        let mut doc = Document::default();
        doc.insert("v".into(), LayerKind::Image(im), None);
        let job = Job {
            doc,
            region: Region::Fixed(Rect::from_center_size(egui::pos2(0.0, 0.0), vec2(64.0, 32.0))),
            size: (64, 32),
            fps: 10.0,
            t0: 0.0,
            t1: 0.5,
            codec: Codec::Png,
            quality: 0,
            mbps: None,
            gpu: false,
            bg: None,
            audio: Vec::new(),
            ss: 1,
            out: dir.join("out.png"),
        };
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(p.result.lock().unwrap().take().unwrap().is_ok());
        let f = image::open(dir.join("out_00003.png")).unwrap().to_rgba8();
        let px = f.get_pixel(32, 16);
        assert!(px[0] > 200 && px[1] < 60 && px[3] == 255, "{px:?}");
    }

    /// An animated GIF with transparency (Ash, 10-22): probed as a looping
    /// video with alpha, its frames keep their transparency through the
    /// export (GPU and CPU), and past its end it starts over (skipped
    /// without ffmpeg).
    #[test]
    fn a_transparent_gif_loops_in_the_export() {
        if crate::video::tools().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join("dv_vexport_gif");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 4 frames at 0.1 s: left half clear, right half red, green, blue, white
        let gif = dir.join("a.gif");
        {
            let f = std::fs::File::create(&gif).unwrap();
            let mut enc = image::codecs::gif::GifEncoder::new(f);
            enc.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
            for c in [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]] {
                let img = image::RgbaImage::from_fn(64, 32, |x, _| if x < 32 { image::Rgba([0, 0, 0, 0]) } else { image::Rgba([c[0], c[1], c[2], 255]) });
                let frame = image::Frame::from_parts(img, 0, 0, image::Delay::from_numer_denom_ms(100, 1));
                enc.encode_frame(frame).unwrap();
            }
        }
        let info = crate::video::probe(&gif).unwrap();
        assert!(info.alpha, "a GIF is transparent");
        assert!((info.fps - 10.0).abs() < 0.5 && (info.duration - 0.4).abs() < 0.05, "{info:?}");
        for gpu in [true, false] {
            let src = ImageSource { id: next_rev(), rgba: Arc::new(image::RgbaImage::new(64, 32)), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([64, 32]), nv12: None };
            let mut im = crate::doc::ImageLayer::new(src, egui::pos2(0.0, 0.0));
            im.video = Some(crate::doc::VideoRef { path: gif.to_string_lossy().into(), info: info.clone(), time: 0.0, speed: 1.0, looping: true, mute: false, volume: 1.0, slot: 1 });
            let mut doc = Document::default();
            doc.insert("g".into(), LayerKind::Image(im), None);
            let out = dir.join(if gpu { "gpu.png" } else { "cpu.png" });
            let job = Job {
                doc,
                region: Region::Fixed(Rect::from_center_size(egui::pos2(0.0, 0.0), vec2(64.0, 32.0))),
                size: (64, 32),
                fps: 10.0,
                t0: 0.0,
                t1: 1.0,
                codec: Codec::Png,
                quality: 0,
                mbps: None,
                gpu,
                bg: None,
                audio: Vec::new(),
                ss: 1,
                out: out.clone(),
            };
            let p = start(job);
            while p.result.lock().unwrap().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(p.result.lock().unwrap().take().unwrap().is_ok());
            let stem = out.file_stem().unwrap().to_string_lossy().to_string();
            // frame k (k-th 0.1 s, numbered from 1) shows GIF frame (k-1) % 4
            let want = [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 255]];
            for k in [1usize, 2, 4, 5, 7] {
                let f = image::open(dir.join(format!("{stem}_{k:05}.png"))).unwrap().to_rgba8();
                let (clear, solid) = (f.get_pixel(8, 16), f.get_pixel(56, 16));
                assert!(clear[3] < 10, "gpu {gpu}, frame {k}: the clear half shows {clear:?}");
                let c = want[(k - 1) % 4];
                let d = (0..3).map(|i| (solid[i] as i32 - c[i] as i32).abs()).max().unwrap();
                assert!(d < 40 && solid[3] > 245, "gpu {gpu}, frame {k}: {solid:?}, want {c:?}");
            }
        }
    }

    /// A camera following a keyed square (position and rotation): in every exported
    /// frame the square sits dead centre, upright, with clean edges, so there is no
    /// lag, trail or smear.
    #[test]
    fn follow_camera_tracks_exactly() {
        let mut doc = Document::default();
        let id = doc.insert(
            "s".into(),
            LayerKind::Shape(ShapeLayer { kind: ShapeKind::Rect, a: pos2(0.0, 0.0), b: pos2(40.0, 40.0), color: Color32::RED, width: 0.0, fill: Some(Color32::RED), rotation: 0.0 }),
            None,
        );
        let l = doc.get_mut(id).unwrap();
        let k0 = crate::anim::key_of(l, 0.0);
        let mut k1 = k0;
        k1.t = 1.0;
        k1.center = [437.3, -211.9];
        k1.rot = 1.1;
        k1.ease = crate::anim::Ease::Linear;
        let mut k0 = k0;
        k0.ease = crate::anim::Ease::Linear;
        l.anim = Some(crate::anim::Anim { keys: vec![k0, k1], ..Default::default() });
        doc.cameras.push(crate::anim::CanvasCam {
            id: 7,
            name: "c".into(),
            rect: Rect::from_center_size(pos2(0.0, 0.0), vec2(100.0, 100.0)),
            anim: Default::default(),
            rot: 0.0,
            follow: Some(crate::anim::Follow { layer: id, pos: true, rot: true, offset: [0.0, 0.0], rot_offset: 0.0 }),
        });
        let dir = std::env::temp_dir().join("dv_follow");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let job = Job { ss: 1, doc, region: Region::Camera(7), size: (100, 100), fps: 10.0, t0: 0.0, t1: 1.0, codec: Codec::Png, quality: 0, mbps: None, gpu: false, bg: Some(Color32::WHITE), audio: Vec::new(), out: dir.join("f.png") };
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(p.result.lock().unwrap().take().unwrap().is_ok());
        for i in 1..=10 {
            let img = image::open(dir.join(format!("f_{i:05}.png"))).unwrap().to_rgba8();
            // red square 40×40 centred: inside red, a few px outside white, on all sides
            for (x, y) in [(50, 50), (33, 33), (66, 66), (33, 66), (66, 33)] {
                let px = img.get_pixel(x, y);
                assert!(px[0] > 230 && px[1] < 40, "frame {i} inside ({x},{y}) {px:?}");
            }
            for (x, y) in [(25, 50), (75, 50), (50, 25), (50, 75)] {
                let px = img.get_pixel(x, y);
                assert!(px[1] > 230, "frame {i} outside ({x},{y}) {px:?}");
            }
        }
    }

    /// Times a 1080p, 60 fps, 2 s export of a project (DV_BENCH_VOID=path.void),
    /// with DV_TIMING's stage breakdown. `cargo test --release bench_export -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_export() {
        let Some(path) = std::env::var_os("DV_BENCH_VOID") else { return };
        let mut doc = crate::io::load_project(std::path::Path::new(&path)).unwrap();
        let region = doc.content_bounds().unwrap();
        // DV_BENCH_LINES="x1,y1,x2,y2,axis;…" (photo pixels): a space on the first
        // photo with two thick texts in it (DV_BENCH_THICK, default 30), animated
        if let Ok(v) = std::env::var("DV_BENCH_LINES") {
            let im = doc.layers.iter().find_map(|l| match &l.kind {
                LayerKind::Image(im) => Some(im.clone()),
                _ => None,
            }).unwrap();
            let sid = doc.new_id();
            let mut sp = crate::persp::Space::new(sid, "s".into(), Rect::from_points(&im.corners()));
            for part in v.split(';') {
                let n: Vec<f32> = part.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if n.len() == 5 {
                    sp.lines.push(crate::persp::VLine { a: im.src_to_world(pos2(n[0], n[1])), b: im.src_to_world(pos2(n[2], n[3])), axis: n[4] as u8 });
                }
            }
            let cam = crate::persp::solve(&sp).unwrap();
            sp.light = Some(crate::persp::Light::facing(&cam));
            doc.spaces.push(sp);
            let thick: f64 = std::env::var("DV_BENCH_THICK").ok().and_then(|v| v.parse().ok()).unwrap_or(30.0);
            for (k, txt) in ["Drifting VOID", "벽에 붙인 글자"].iter().enumerate() {
                let c = im.center + egui::vec2(-150.0, 60.0 + 70.0 * k as f32);
                let t = crate::doc::TextLayer { pos: c, text: txt.to_string(), size: 48.0, color: Color32::from_rgb(255, 214, 90), family: String::new(), style: String::new(), bg: None, wrap: 0.0, rotation: 0.0, blend: Default::default(), align: Default::default(), look: Default::default() };
                let id = doc.insert("t".into(), LayerKind::Text(t), None);
                let l = doc.get_mut(id).unwrap();
                let b = l.bounds().unwrap();
                let mut pl = crate::persp::Placement::facing(sid, &cam, b.center());
                pl.thick = thick;
                l.place = Some(pl);
                // turns over the two seconds (re-projected every frame)
                let k0 = crate::anim::key_of(l, 0.0);
                let mut k1 = k0;
                k1.t = 2.0;
                if let Some(p) = k1.place.as_mut() {
                    p.rot[1] += 40.0;
                }
                l.anim = Some(crate::anim::Anim { keys: vec![k0, k1], ..Default::default() });
            }
        }
        let ss: u8 = std::env::var("DV_BENCH_SS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let gpu = std::env::var_os("DV_BENCH_CPU").is_none();
        let out = std::env::temp_dir().join("dv_bench.mp4");
        let job = Job { doc, region: Region::Fixed(region), size: (1920, 1080), fps: 60.0, t0: 0.0, t1: 2.0, codec: Codec::H264, quality: 23, mbps: None, gpu, bg: None, audio: vec![], ss, out };
        let t = std::time::Instant::now();
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("total {:.2} s, ss {ss}, gpu {gpu}: {:?}", t.elapsed().as_secs_f64(), p.result.lock().unwrap());
    }

    /// DV_BENCH_CLIP=path: one video layer filling a frame of its own size,
    /// exported at its fps for 5 s (DV_BENCH_SS, default 2), with DV_TIMING.
    #[test]
    #[ignore]
    fn bench_video_export() {
        let Some(path) = std::env::var_os("DV_BENCH_CLIP") else { return };
        let p = PathBuf::from(path);
        let info = crate::video::probe(&p).unwrap();
        let size = info.preview_size(crate::video::PREVIEW_SIDE);
        let img = crate::video::frame_at(&p, 0.0, size).unwrap();
        let src = ImageSource { id: next_rev(), rgba: Arc::new(img), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([info.width, info.height]), nv12: None };
        let (w, h) = (info.width as f32, info.height as f32);
        let im = crate::doc::ImageLayer { src, center: egui::pos2(w / 2.0, h / 2.0), scale: 1.0, rotation: 0.0, crop: Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h)), adjust: Default::default(), video: None };
        let mut doc = Document::default();
        let id = doc.insert("v".into(), LayerKind::Image(im), None);
        if let Some(LayerKind::Image(im)) = doc.get_mut(id).map(|l| &mut l.kind) {
            im.video = Some(crate::doc::VideoRef { path: p.to_string_lossy().into(), info: info.clone(), time: 0.0, speed: 1.0, looping: false, mute: true, volume: 1.0, slot: next_rev() });
        }
        let ss: u8 = std::env::var("DV_BENCH_SS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let out = std::env::temp_dir().join("dv_bench_clip.mp4");
        let region = Rect::from_min_size(egui::Pos2::ZERO, vec2(w, h));
        let job = Job { doc, region: Region::Fixed(region), size: (info.width, info.height), fps: info.fps, t0: 0.0, t1: 5.0f64.min(info.duration), codec: Codec::H264, quality: 23, mbps: None, gpu: true, bg: None, audio: vec![], ss, out };
        let t = std::time::Instant::now();
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("total {:.2} s, ss {ss}: {:?}", t.elapsed().as_secs_f64(), p.result.lock().unwrap());
    }

    /// Colour patches through the NV12 path and back through ffmpeg's decoder,
    /// then as a video layer exported again: within a few levels; and the CPU's
    /// NV12 conversion against the GPU's (skipped without ffmpeg).
    #[test]
    fn nv12_colours_round_trip() {
        if crate::video::tools().is_none() {
            return;
        }
        let cols = [Color32::from_rgb(230, 40, 30), Color32::from_rgb(40, 200, 60), Color32::from_rgb(30, 60, 220), Color32::from_rgb(250, 250, 250), Color32::from_rgb(128, 128, 128), Color32::from_rgb(20, 20, 20), Color32::from_rgb(240, 200, 60), Color32::from_rgb(120, 60, 180)];
        let mut doc = Document::default();
        for (i, c) in cols.iter().enumerate() {
            let x = (i % 4) as f32 * 40.0;
            let y = (i / 4) as f32 * 40.0;
            doc.insert("p".into(), LayerKind::Shape(ShapeLayer { kind: ShapeKind::Rect, a: pos2(x, y), b: pos2(x + 40.0, y + 40.0), color: *c, width: 0.0, fill: Some(*c), rotation: 0.0 }), None);
        }
        // the CPU's NV12 conversion matches the GPU's (frames the CPU drew)
        let region = Rect::from_min_max(pos2(0.0, 0.0), pos2(160.0, 80.0));
        let gpu = crate::gpu::with_gpu(|g| {
            let p = g.submit(&doc, region.center(), region.size(), 0.0, 1.0, Some(Color32::BLACK), 1, true).unwrap();
            g.finish(p).unwrap()
        });
        if let Some(crate::gpu::Frame::Nv12(data, ..)) = gpu {
            let pm = crate::export::render(&doc, region, 1.0, Some(Color32::BLACK)).unwrap();
            let cpu = crate::gpu::nv12_of(&pm);
            let worst = data.iter().zip(&cpu).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
            assert!(worst <= 2, "CPU and GPU NV12 differ by {worst}");
        }
        {
            let out = std::env::temp_dir().join("dv_nv12_false.mp4");
            let _ = std::fs::remove_file(&out);
            let job = Job { doc: doc.clone(), region: Region::Fixed(Rect::from_min_max(pos2(0.0, 0.0), pos2(160.0, 80.0))), size: (160, 80), fps: 10.0, t0: 0.0, t1: 0.5, codec: Codec::H264, quality: 8, mbps: None, gpu: false, bg: Some(Color32::BLACK), audio: vec![], ss: 1, out: out.clone() };
            let p = start(job);
            while p.result.lock().unwrap().is_none() {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert!(matches!(&*p.result.lock().unwrap(), Some(Ok(_))), "{:?}", p.result.lock().unwrap());
            let img = crate::video::frame_at(&out, 0.2, (160, 80)).unwrap();
            for (i, c) in cols.iter().enumerate() {
                let (x, y) = ((i % 4) as u32 * 40 + 20, (i / 4) as u32 * 40 + 20);
                let px = img.get_pixel(x, y);
                let d = (0..3).map(|k| (px[k] as i32 - [c.r(), c.g(), c.b()][k] as i32).abs()).max().unwrap();
                assert!(d <= 4, "patch {i} {c:?} came back {px:?}");
            }
        }
        // that video as a video layer, exported again: the decoder's NV12 frames
        // turned into RGB on the GPU keep their colours
        let src = std::env::temp_dir().join("dv_nv12_false.mp4");
        let info = crate::video::probe(&src).unwrap();
        let first = crate::video::frame_at(&src, 0.0, (160, 80)).unwrap();
        let im = crate::doc::ImageLayer { src: ImageSource { id: next_rev(), rgba: Arc::new(first), encoded: Arc::new(Vec::new()), ext: "png".into(), logical: Some([160, 80]), nv12: None }, center: pos2(80.0, 40.0), scale: 1.0, rotation: 0.0, crop: Rect::from_min_size(pos2(0.0, 0.0), vec2(160.0, 80.0)), adjust: Default::default(), video: None };
        let mut vd = Document::default();
        let id = vd.insert("v".into(), LayerKind::Image(im), None);
        if let Some(LayerKind::Image(im)) = vd.get_mut(id).map(|l| &mut l.kind) {
            im.video = Some(crate::doc::VideoRef { path: src.to_string_lossy().into(), info, time: 0.0, speed: 1.0, looping: false, mute: true, volume: 1.0, slot: next_rev() });
        }
        let out = std::env::temp_dir().join("dv_nv12_again.mp4");
        let _ = std::fs::remove_file(&out);
        let job = Job { doc: vd, region: Region::Fixed(Rect::from_min_max(pos2(0.0, 0.0), pos2(160.0, 80.0))), size: (160, 80), fps: 10.0, t0: 0.0, t1: 0.4, codec: Codec::H264, quality: 8, mbps: None, gpu: false, bg: Some(Color32::BLACK), audio: vec![], ss: 1, out: out.clone() };
        let p = start(job);
        while p.result.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(matches!(&*p.result.lock().unwrap(), Some(Ok(_))), "{:?}", p.result.lock().unwrap());
        let img = crate::video::frame_at(&out, 0.2, (160, 80)).unwrap();
        for (i, c) in cols.iter().enumerate() {
            let (x, y) = ((i % 4) as u32 * 40 + 20, (i / 4) as u32 * 40 + 20);
            let px = img.get_pixel(x, y);
            let d = (0..3).map(|k| (px[k] as i32 - [c.r(), c.g(), c.b()][k] as i32).abs()).max().unwrap();
            assert!(d <= 6, "video layer: patch {i} {c:?} came back {px:?}");
        }
    }
}
