//! Clips de fond des menus : image fixe, video ou musique, avec le decor de la page.
use super::{add_clip, bad, cached_clip, fnv1a, BuildEnv, Decor, Result};
use crate::disc::DiscWriter;
use crate::ffmpeg::{self, EncodeOpts, Error, Tools};
use crate::film::make_still_file;
use crate::i18n::tr;
use crate::palette::RgbaImage;
use crate::trf;
use crate::tsclip::{ClipScan, FRAME_RATES};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

/// Fond anime (video) et/ou sonore (musique) des menus du projet.
pub(super) struct MenuBg {
    pub(super) video: Option<PathBuf>,
    /// garder le son de la video de fond (a defaut de musique)
    pub(super) video_audio: bool,
    pub(super) music: Option<PathBuf>,
    /// duree des fonds animes ou sonores (s)
    pub(super) seconds: f64,
    pub(super) lang: [u8; 3],
    pub(super) cache: Option<PathBuf>,
}

impl MenuBg {
    /// La duree est celle de la video, sinon de la musique, sinon `still_s` ; le son de la video demande qu'elle en ait un.
    pub(super) fn new(tools: &Tools, video: Option<PathBuf>, keep_sound: bool, music: Option<PathBuf>, still_s: f64, lang: [u8; 3], cache: Option<PathBuf>) -> Result<MenuBg> {
        let (mut video_audio, mut seconds) = (keep_sound && video.is_some(), still_s);
        if let Some(v) = &video {
            let info = ffmpeg::probe(tools, v)?;
            video_audio &= info.has_audio;
            seconds = info.duration_s.max(1.0);
        } else if let Some(m) = &music {
            seconds = ffmpeg::probe_duration(tools, m)?.max(1.0);
        }
        Ok(MenuBg { video, video_audio, music, seconds, lang, cache })
    }
    pub(super) fn animated(&self) -> bool { self.video.is_some() || self.music.is_some() }
}

pub(super) fn fps_str(fps: f64) -> Result<&'static str> {
    let _ = FRAME_RATES;
    Ok(match fps {
        x if x == 23.976 => "24000/1001",
        x if x == 24.0 => "24",
        x if x == 25.0 => "25",
        x if x == 29.97 => "30000/1001",
        x if x == 50.0 => "50",
        x if x == 59.94 => "60000/1001",
        x => return bad(trf!("frame rate {} not supported", x)),
    })
}

/// Image fixe -> clip de fond numero `num` (m2ts + clpi dans `files`).
#[allow(clippy::too_many_arguments)]
fn still_clip(tools: &Tools, cancel: &AtomicBool, png: &Path, seconds: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    let f = files.work_path("clip.m2ts");
    make_still_file(tools, png, seconds, size, fps, opts, None, cancel, &f)?;
    add_clip(files, num, &f, &[*b"und"], &[])
}

/// Identite d'un fichier pour les cles de cache : chemin, taille, date de modification.
fn file_id(p: &Path) -> String {
    let md = std::fs::metadata(p).ok();
    let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{}|{}|{mtime}", p.display(), md.map_or(0, |m| m.len()))
}

/// Clip de fond numero `num` : image fixe `image` (fond fixe sans son : comme avant), ou fond anime/sonore (video du projet, ou
/// `image` accompagnee de la musique), avec le calque `layer` (textes et images de la page) pose sur la video.
#[allow(clippy::too_many_arguments)]
pub(super) fn menu_bg_clip(env: &BuildEnv, mb: &MenuBg, image: Option<&Path>, layer: Option<&RgbaImage>, tmp: &Path, name: &str, fond_s: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    if !mb.animated() {
        let img = image.ok_or_else(|| Error::Format(tr("menu background: missing image").into()))?;
        return still_clip(env.tools, env.cancel, img, fond_s, size, fps, opts, files, num);
    }
    let layer_png = match layer {
        Some(l) if l.data.chunks_exact(4).any(|p| p[3] > 0) => {
            let f = tmp.join(format!("{name}_calque.png"));
            let bytes = crate::png::write_png(l);
            std::fs::write(&f, &bytes)?;
            Some((f, fnv1a(&bytes)))
        }
        _ => None,
    };
    let visual = match &mb.video {
        Some(v) => ffmpeg::BgVisual::Video(v, mb.video_audio),
        None => ffmpeg::BgVisual::Image(image.ok_or_else(|| Error::Format(tr("menu background: missing image").into()))?),
    };
    let vis_id = match visual { ffmpeg::BgVisual::Video(v, a) => format!("{}|{a}", file_id(v)), ffmpeg::BgVisual::Image(i) => format!("{:x}", fnv1a(&std::fs::read(i)?)) };
    let key = format!(
        "{:016x}",
        fnv1a(format!("fond|{vis_id}|{:?}|{}|{size:?}|{fps}|{:.3}|{}|{}|{}|{}", layer_png.as_ref().map(|l| l.1), mb.music.as_deref().map(file_id).unwrap_or_default(),
                      mb.seconds, opts.crf, opts.preset, opts.audio_bitrate, String::from_utf8_lossy(&mb.lang)).as_bytes())
    );
    let cache_file = mb.cache.as_ref().map(|d| d.join(format!("fond_{key}.m2ts")));
    let clip = cached_clip(files, cache_file, |f| {
        crate::film::make_menu_bg_file(env.tools, visual, layer_png.as_ref().map(|l| l.0.as_path()), mb.music.as_deref(), mb.seconds, size, fps, mb.lang, opts, None, env.cancel, f).map(|_| ())
    })?;
    add_clip(files, num, &clip, &[mb.lang], &[])
}

/// Fond propre a une page personnalisee : compose (base + textes + images), ou, avec un fond video, calque des textes et images
/// pose sur la video ; puis encode.
#[allow(clippy::too_many_arguments)]
pub(super) fn own_background(env: &BuildEnv, mb: &MenuBg, base: &Option<PathBuf>, size: (u32, u32), decor: &[Decor], tmp: &Path, name: &str, seconds: f64, fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    if mb.video.is_some() {
        let layer = env.renderer.compose_layer(size, decor).map_err(Error::Format)?;
        return menu_bg_clip(env, mb, None, Some(&layer), tmp, name, seconds, size, fps, opts, files, num);
    }
    let img = env.renderer.compose_background(base.as_deref(), size, decor).map_err(Error::Format)?;
    let f = tmp.join(name);
    std::fs::write(&f, crate::png::write_png(&img))?;
    menu_bg_clip(env, mb, Some(&f), None, tmp, name, seconds, size, fps, opts, files, num)
}
