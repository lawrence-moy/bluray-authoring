//! Tests avec un vrai ffmpeg (ignores si ffmpeg est absent). Une source synthetique est generee par ffmpeg lui-meme.
use bdauthor_core::ffmpeg::*;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

fn workdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bdauthor_test_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn source(tools: &Tools, dir: &PathBuf) -> PathBuf {
    let p = dir.join("src.mp4");
    let ok = Command::new(&tools.ffmpeg)
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=25:duration=2", "-f", "lavfi", "-i", "sine=duration=2",
               "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&p).status().unwrap().success();
    assert!(ok);
    p
}

#[test]
fn bout_en_bout() {
    let Ok(tools) = Tools::locate() else { eprintln!("ffmpeg absent : test ignore"); return };
    let dir = workdir("e2e");
    let src = source(&tools, &dir);
    let info = probe(&tools, &src).unwrap();
    assert_eq!((info.width, info.height, info.fps_num), (640, 360, 25));
    assert!(info.has_audio && !info.full_range);

    let ts = dir.join("out.ts");
    let mut max = 0.0f64;
    let tg = encode_to_ts(&tools, &src, &ts, &info, &EncodeOpts { preset: "ultrafast".into(), ..Default::default() },
                          &mut |p| max = max.max(p), &AtomicBool::new(false)).unwrap();
    assert_eq!(tg.label, "720p50 (cadence doublee)"); // 25 i/s en definition standard -> 720p50 (chaque image doublee)
    assert_eq!(max, 1.0);
    assert_eq!(std::fs::metadata(&ts).unwrap().len() % 188, 0);

    let png = dir.join("t.png");
    extract_thumbnail(&tools, &src, &png, (320, 180), None, info.duration_s).unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 100);

    let still = dir.join("still.ts");
    make_still_ts(&tools, &png, &still, 1.0, (1280, 720), "60000/1001", &EncodeOpts { preset: "ultrafast".into(), ..Default::default() },
                  &AtomicBool::new(false)).unwrap();
    assert!(std::fs::metadata(&still).unwrap().len() > 188);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn annulation_et_erreurs() {
    let Ok(tools) = Tools::locate() else { return };
    let dir = workdir("err");
    let src = source(&tools, &dir);
    let info = probe(&tools, &src).unwrap();

    let cancel = AtomicBool::new(true);
    let r = encode_to_ts(&tools, &src, &dir.join("c.ts"), &info, &EncodeOpts::default(), &mut |_| {}, &cancel);
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");

    let bad = dir.join("pas_une_video.mp4");
    std::fs::write(&bad, b"ceci n'est pas une video").unwrap();
    assert!(matches!(probe(&tools, &bad), Err(Error::Probe(_))));
    assert!(probe(&tools, &dir.join("absent.mp4")).is_err());

    // source sans piste audio : une piste muette est ajoutee
    let muet = dir.join("muet.mp4");
    assert!(Command::new(&tools.ffmpeg).args(["-y", "-v", "error", "-i"]).arg(&src).args(["-an", "-c:v", "copy"]).arg(&muet).status().unwrap().success());
    let info2 = probe(&tools, &muet).unwrap();
    assert!(!info2.has_audio);
    let r = encode_to_ts(&tools, &muet, &dir.join("m.ts"), &info2, &EncodeOpts::default(), &mut |_| {}, &AtomicBool::new(false));
    assert!(r.is_ok(), "{r:?}");
    cancel.store(false, Ordering::Relaxed);
    let _ = std::fs::remove_dir_all(dir);
}

/// Une image de fond qui n'est pas en 16/9 est rognee, pas etiree, comme sur les pages qui ont un decor.
#[test]
fn still_background_is_cropped_not_stretched() {
    let Ok(tools) = Tools::locate() else { eprintln!("ffmpeg absent : test ignore"); return };
    let dir = workdir("fond");
    let (png, ts, raw) = (dir.join("f.png"), dir.join("f.ts"), dir.join("f.raw"));
    let run = |a: &[&str]| assert!(Command::new(&tools.ffmpeg).args(["-y", "-v", "error"]).args(a).status().unwrap().success(), "{a:?}");
    run(&["-f", "lavfi", "-i", "color=c=blue:size=1000x1000", "-vf", "drawbox=x=400:y=400:w=200:h=200:color=white:t=fill", "-frames:v", "1", png.to_str().unwrap()]);
    make_still_ts(&tools, &png, &ts, 0.5, (1280, 720), "24000/1001", &EncodeOpts { preset: "ultrafast".into(), ..Default::default() }, &AtomicBool::new(false)).unwrap();
    let o = probe(&tools, &ts).unwrap();
    assert_eq!((o.width, o.height, o.sar), (1280, 720, 1.0));
    run(&["-i", ts.to_str().unwrap(), "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", raw.to_str().unwrap()]);
    let d = std::fs::read(&raw).unwrap();
    let w = (0..1280).filter(|x| d[360 * 1280 + x] > 150).count();
    let h = (0..720).filter(|y| d[y * 1280 + 640] > 150).count();
    assert!(w.abs_diff(256) <= 3 && h.abs_diff(256) <= 3, "{w} x {h}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Un carre blanc au centre de la source garde ses proportions (en 16:15, 200 pixels de large en valent 213), et les bandes sont noires ; pixels carres en sortie.
#[test]
fn pictures_are_never_stretched() {
    let Ok(tools) = Tools::locate() else { eprintln!("ffmpeg absent : test ignore"); return };
    let dir = workdir("bandes");
    let run = |a: &[&str]| assert!(Command::new(&tools.ffmpeg).args(["-y", "-v", "error"]).args(a).status().unwrap().success(), "{a:?}");
    // (taille, cadence, options du filtre, entrelace, rotation) -> (sortie, taille du carre, un point dans une bande noire)
    type Case = (&'static str, &'static str, &'static str, bool, &'static str, (u32, u32), (u32, u32), Option<(u32, u32)>);
    let cases: [Case; 6] = [
        ("1920x800", "24000/1001", "", false, "0", (1920, 1080), (200, 200), Some((960, 70))),
        ("720x576", "25", ",setsar=16/15", false, "0", (1280, 720), (266, 250), Some((80, 360))),
        ("1080x1920", "30", "", false, "0", (1920, 1080), (112, 112), Some((300, 540))),
        ("1920x1080", "30", "", false, "90", (1920, 1080), (112, 112), Some((300, 540))),
        ("1920x800", "25", "", true, "0", (1920, 1080), (200, 200), Some((960, 70))),
        ("1920x1080", "24000/1001", "", false, "0", (1920, 1080), (200, 200), None),
    ];
    for (k, (size, rate, extra, interlaced, rot, want, side, bar)) in cases.into_iter().enumerate() {
        let (src, flat, ts, raw) = (dir.join(format!("{k}.mp4")), dir.join(format!("{k}p.mp4")), dir.join(format!("{k}.ts")), dir.join(format!("{k}.raw")));
        let vf = format!("drawbox=x=(iw-200)/2:y=(ih-200)/2:w=200:h=200:color=white:t=fill{extra}");
        let mut a = vec!["-f", "lavfi", "-i"];
        let input = format!("color=c=blue:size={size}:rate={rate}:duration=0.4");
        a.extend([input.as_str(), "-vf", &vf, "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p"]);
        if interlaced { a.extend(["-flags", "+ildct+ilme", "-x264-params", "tff=1"]); }
        a.push(flat.to_str().unwrap());
        run(&a);
        run(&["-display_rotation", rot, "-i", flat.to_str().unwrap(), "-c", "copy", src.to_str().unwrap()]);
        let info = probe(&tools, &src).unwrap();
        assert_eq!((info.interlaced(), info.rotation.rem_euclid(180)), (interlaced, rot.parse::<i32>().unwrap()), "{size} {info:?}");
        encode_to_ts(&tools, &src, &ts, &info, &EncodeOpts { preset: "ultrafast".into(), ..Default::default() }, &mut |_| {}, &AtomicBool::new(false)).unwrap();
        let o = probe(&tools, &ts).unwrap();
        assert_eq!(((o.width, o.height), o.sar), (want, 1.0), "{size}");
        run(&["-i", ts.to_str().unwrap(), "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", raw.to_str().unwrap()]);
        let d = std::fs::read(&raw).unwrap();
        let at = |x: u32, y: u32| d[(y * want.0 + x) as usize];
        let (w, h) = ((0..want.0).filter(|&x| at(x, want.1 / 2) > 150).count() as u32, (0..want.1).filter(|&y| at(want.0 / 2, y) > 150).count() as u32);
        assert!(w.abs_diff(side.0) <= 3 && h.abs_diff(side.1) <= 3, "{size} {rot} : carre de {w} x {h}, {side:?} attendu");
        if let Some((x, y)) = bar { assert!(at(x, y) <= 18, "{size} {rot} : bande a {}", at(x, y)); }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Une piste avancee (decalage negatif) perd son debut : l'image commence avec le clip, et les chapitres comptes depuis le debut
/// du clip restent justes.
#[test]
fn audio_moved_earlier_does_not_delay_the_picture() {
    use bdauthor_core::audio::AudioTrackCfg;
    let Ok(tools) = Tools::locate() else { eprintln!("ffmpeg absent : test ignore"); return };
    let dir = workdir("avance");
    let src = source(&tools, &dir);
    let opts = EncodeOpts { preset: "ultrafast".into(), ..Default::default() };
    let make = |offset_ms: i64| {
        let t = AudioTrackCfg { offset_ms, ..AudioTrackCfg::embedded(0, "fra") };
        bdauthor_core::film::make_film_m2ts_tracks(&tools, &src, &[*b"fra"], &[t], &opts, Some(&dir), &mut |_| {}, &AtomicBool::new(false))
    };
    let (clip, _) = make(-1000).unwrap();
    let sc = bdauthor_core::tsclip::scan_clip(&clip).unwrap();
    assert!((sc.end90 - sc.start90) as f64 / 90000.0 < 2.1, "duree de l'image, sans attente");
    let e = bdauthor_core::film::load_encoded_m2ts(&clip).unwrap();
    let image = e.video.iter().map(|v| v.pts).min().unwrap() as i64;
    let (a, b) = (e.audio[0].pts as i64, e.audio.last().unwrap().pts as i64);
    assert!((a - image).abs() < 9000, "le son commence avec l'image");
    assert!(((b - image) as f64 / 90000.0 - 1.0).abs() < 0.15, "il reste la seconde moitie du son");
    // rien ne reste de la piste : refuse, avec une explication
    assert!(make(-60_000).unwrap_err().to_string().contains("offset"));
    let _ = std::fs::remove_dir_all(&dir);
}
