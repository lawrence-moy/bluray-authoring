//! Multiplexeur M2TS d'un film H.264 + AC3 — equivalent de `vmux.py` (memes regles, memes operations flottantes dans le meme ordre,
//! pour produire exactement les memes octets).
use crate::ffmpeg::Error;
use crate::mux::*;
use crate::spool::{Blob, Cursor, Memory, Store};
use std::io::Write;

pub const STREAM_ID_VIDEO: u8 = 0xE0;
pub const STREAM_ID_AUDIO: u8 = 0xBD;
/// Identifiant d'extension des paquets AC-3 (stream_id 0xFD), celui qu'ecrit ffmpeg pour les Blu-ray.
pub const AC3_PES_EXT: u8 = 0x71;
pub const AC3_FRAME_TICKS: u64 = 2880; // 1536 echantillons a 48 kHz en ticks de 90 kHz
pub const AC3_WORDS_48K: [u16; 38] = [64, 64, 80, 80, 96, 96, 112, 112, 128, 128, 160, 160, 192, 192, 224, 224, 256, 256, 320, 320,
                                      384, 384, 448, 448, 512, 512, 640, 640, 768, 768, 896, 896, 1024, 1024, 1152, 1152, 1280, 1280];

/// `D` : contenu en memoire, ou sa place dans un fichier tampon (voir `spool`).
#[derive(Debug, Clone, PartialEq)]
pub struct VideoAu<D = Vec<u8>> {
    pub pts: u64,
    pub dts: Option<u64>,
    pub data: D, // unite d'acces, Annex B
}
#[derive(Debug, Clone, PartialEq)]
pub struct AudioFrame<D = Vec<u8>> {
    pub pts: u64,
    pub data: D,
    /// partie haute definition de la trame (extension DTS-HD), vide sinon : ecrite dans un second PES de meme PTS ; la trame
    /// est alors en paquets « etendus » (stream_id 0xFD, extension 0x71 pour `data`, 0x72 pour `ext`), comme sur les Blu-ray
    pub ext: D,
}

/// PES d'un flux a identifiant etendu (stream_id 0xFD, `ext` : stream_id_extension), avec PTS : en-tete des pistes audio
/// haute definition des Blu-ray (memes octets d'extension que ffmpeg en mode m2ts).
pub fn build_pes_ext(ext: u8, pts: u64, data: &[u8]) -> Result<Vec<u8>, String> {
    let length = 3 + 5 + 3 + data.len();
    if length > 0xFFFF {
        return Err("PES trop long".into());
    }
    let mut o = vec![0, 0, 1, 0xFD];
    o.extend_from_slice(&(length as u16).to_be_bytes());
    // PTS + PES_extension_flag ; extension : PES_extension_flag_2, longueur 1, identifiant
    o.extend_from_slice(&[0x84, 0x81, 8]);
    o.extend(ts5(0b0010, pts));
    o.extend_from_slice(&[0x01, 0x81, ext & 0x7F]);
    o.extend_from_slice(data);
    Ok(o)
}

pub fn build_pes(stream_id: u8, pts: u64, dts: Option<u64>, data: &[u8]) -> Result<Vec<u8>, String> {
    let (flags, ts): (u8, Vec<u8>) = match dts {
        Some(d) if d != pts => (0xC0, [ts5(0b0011, pts), ts5(0b0001, d)].concat()),
        _ => (0x80, ts5(0b0010, pts).to_vec()),
    };
    let mut length = 3 + ts.len() + data.len();
    if length > 0xFFFF {
        if stream_id != STREAM_ID_VIDEO {
            return Err("PES trop long".into());
        }
        length = 0;
    }
    let mut o = vec![0, 0, 1, stream_id];
    o.extend_from_slice(&(length as u16).to_be_bytes());
    o.extend_from_slice(&[0x84, flags, ts.len() as u8]);
    o.extend(ts);
    o.extend_from_slice(data);
    Ok(o)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// `idx` : image video
    Video,
    /// trame de la piste audio `stream` : partie principale, ou extension (second PES)
    Audio { ext: bool },
    /// PES de la piste de sous-titres `stream`
    Sub,
}

/// Un PES a placer : son contenu n'est relu qu'au moment de l'ecrire.
struct Item {
    deadline: u64, // heure de decodage, ticks 27 MHz
    kind: Kind,
    stream: u16,
    idx: u32,
    packets: u32,
}

enum Slot {
    Pcr,
    Psi(usize, u8), // (indice de section PAT/PMT/SIT, compteur de continuite)
    Pkt(usize, usize),
}

/// Place les paquets dans le temps et les annonce un par un a `out` (heure d'arrivee, paquet). Retourne le plus grand retard sur une
/// heure de decodage (negatif ou nul : tout arrive a temps). `finish(i, t)` : fin d'arrivee du PES `i`.
fn schedule(
    items: &[Item], dt: f64, lead: f64, pcr_i: f64, psi_i: f64, margin: f64,
    mut out: impl FnMut(f64, Slot) -> Result<(), Error>, mut finish: impl FnMut(usize, f64),
) -> Result<f64, Error> {
    let mut t = items[0].deadline as f64 - lead - 4.0 * dt;
    let (mut psi_t, mut pcr_t): (f64, f64);
    let mut cc = [0u8; 3];
    macro_rules! psi {
        () => {{
            psi_t = t;
            for k in 0..3 {
                out(t, Slot::Psi(k, cc[k]))?;
                cc[k] = (cc[k] + 1) & 15;
                t += dt;
            }
        }};
    }
    macro_rules! pcr {
        () => {{
            pcr_t = t;
            out(t, Slot::Pcr)?;
            t += dt;
        }};
    }
    psi!();
    pcr!();
    let mut late = f64::NEG_INFINITY;
    for (ii, it) in items.iter().enumerate() {
        let want = it.deadline as f64 - lead;
        while t < want {
            let (due_pcr, due_psi) = (pcr_t + pcr_i, psi_t + psi_i);
            let due = due_pcr.min(due_psi);
            if due >= want {
                t = want;
                break;
            }
            t = t.max(due);
            if due_pcr <= due_psi { pcr!() } else { psi!() }
        }
        if t - psi_t >= psi_i {
            psi!();
        }
        for k in 0..it.packets as usize {
            if t - pcr_t >= pcr_i {
                pcr!();
            }
            out(t, Slot::Pkt(ii, k))?;
            t += dt;
        }
        finish(ii, t);
        late = late.max(t - it.deadline as f64 + margin);
    }
    Ok(late)
}

/// Debit total (video + audio, kb/s) qu'un clip peut porter avec les parametres par defaut du multiplexage (`peak_rate`), avec une
/// marge de 5 % pour les paquets de service (PCR, tables).
pub const MUX_BUDGET_KBPS: u32 = 33_700;

#[derive(Debug, Clone, Copy)]
pub struct MuxParams {
    pub video_pid: u16,
    pub audio_pid: u16,
    pub pmt_pid: u16,
    pub pcr_pid: u16,
    pub peak_rate: u32,
    pub lead_s: f64,
    pub pcr_interval_s: f64,
    pub psi_interval_s: f64,
    pub margin_s: f64,
}
impl Default for MuxParams {
    fn default() -> Self {
        MuxParams { video_pid: 0x1011, audio_pid: 0x1100, pmt_pid: 0x0100, pcr_pid: 0x1001, peak_rate: 88750, lead_s: 0.483,
                    pcr_interval_s: 0.09, psi_interval_s: 0.25, margin_s: 0.002 }
    }
}

#[derive(Debug, Clone)]
pub struct MuxStats {
    pub paquets: usize,
    pub octets: usize,
    pub avance_s: f64,
    pub debit_pic_mbps: f64,
    pub ecart_pcr_max_ms: f64,
    pub tampon_video_max_octets: i64,
    pub pcr: usize,
}

/// Piste de sous-titres PGS a multiplexer : PID et PES (dans l'ordre du flux), horodatages en 90 kHz.
#[derive(Debug, Clone)]
pub struct SubTrack {
    pub pid: u16,
    pub specs: Vec<PesSpec>,
}

/// `video` : unites d'acces en ordre de decodage ; `audio` : trames AC3 ; temps en 90 kHz. `pmt_streams` : flux de la PMT.
/// Tout est en memoire (petits flux) ; voir `mux_streams` pour un film.
pub fn mux_film(video: &[VideoAu], audio: &[AudioFrame], pmt_streams: &[PmtStream], p: &MuxParams) -> Result<(Vec<u8>, MuxStats), Error> {
    let mut buf = Vec::new();
    let stats = mux_streams(&Memory, video, &[(p.audio_pid, audio)], &[], pmt_streams, p, &mut buf)?;
    Ok((buf, stats))
}

/// Facon d'ecrire les trames d'une piste audio en PES.
#[derive(Clone, Copy, PartialEq)]
enum AudioPes { Ac3, TrueHd, Other }

/// En-tete et contenu du PES d'une trame audio (`has_ext` : la trame a une extension).
fn audio_pes(style: AudioPes, ext: bool, has_ext: bool, pts: u64, data: &[u8]) -> Result<Vec<u8>, String> {
    match (style, ext) {
        // TrueHD : coeur AC-3 (extension 0x76) puis unites TrueHD (0x72)
        (AudioPes::TrueHd, false) => build_pes_ext(crate::truehd::PES_EXT_CORE, pts, data),
        (AudioPes::TrueHd, true) => build_pes_ext(crate::truehd::PES_EXT_TRUEHD, pts, data),
        (_, true) => build_pes_ext(crate::dts::PES_EXT_HD, pts, data),
        (_, false) if has_ext => build_pes_ext(crate::dts::PES_EXT_CORE, pts, data),
        // AC-3 : paquets « etendus » 0xFD + extension 0x71, comme ffmpeg en mode m2ts (certains lecteurs l'exigent)
        (AudioPes::Ac3, false) => build_pes_ext(AC3_PES_EXT, pts, data),
        // LPCM et DTS simple : flux prive 1 (0xBD)
        (AudioPes::Other, false) => build_pes(STREAM_ID_AUDIO, pts, None, data),
    }
}

/// Multiplexe un film et ecrit le clip dans `out` au fur et a mesure. `audios` : (PID, trames) de chaque piste ; `subs` : pistes de
/// sous-titres PGS. Le contenu des images et des trames est relu dans `store` au moment d'ecrire ses paquets.
pub fn mux_streams<D: Blob, S: Store<D>>(
    store: &S, video: &[VideoAu<D>], audios: &[(u16, &[AudioFrame<D>])], subs: &[SubTrack], pmt_streams: &[PmtStream], p: &MuxParams, out: &mut dyn Write,
) -> Result<MuxStats, Error> {
    let bad = |m: &str| Error::Format(m.into());
    if video.is_empty() {
        return Err(bad("aucune image video"));
    }
    let rate = p.peak_rate as u64 * 50;
    let dt = (188u64 * 27_000_000) as f64 / rate as f64;
    let styles: Vec<AudioPes> = audios.iter().map(|(pid, _)| match pmt_streams.iter().find(|s| s.pid == *pid).map(|s| s.stream_type) {
        Some(0x81) => AudioPes::Ac3,
        Some(crate::truehd::STREAM_TYPE) => AudioPes::TrueHd,
        _ => AudioPes::Other,
    }).collect();
    let mut items: Vec<Item> = Vec::with_capacity(video.len() + audios.iter().map(|a| a.1.len()).sum::<usize>() + subs.iter().map(|t| t.specs.len()).sum::<usize>());
    // nombre de paquets d'un PES : sa taille se deduit de celle d'un PES sans contenu
    let count = |empty: Vec<u8>, size: usize| (empty.len() + size).div_ceil(PAYLOAD) as u32;
    for (k, v) in video.iter().enumerate() {
        let packets = count(build_pes(STREAM_ID_VIDEO, v.pts, v.dts, &[])?, v.data.size());
        items.push(Item { deadline: v.dts.unwrap_or(v.pts) * 300, kind: Kind::Video, stream: 0, idx: k as u32, packets });
    }
    for (s, (_, frames)) in audios.iter().enumerate() {
        for (k, a) in frames.iter().enumerate() {
            let has_ext = !a.ext.is_blank();
            // TrueHD : une trame peut n'avoir que le coeur ou que les unites
            for (ext, d) in [(false, &a.data), (true, &a.ext)] {
                if if ext { !has_ext } else { styles[s] == AudioPes::TrueHd && d.is_blank() } { continue; }
                let empty = audio_pes(styles[s], ext, has_ext, a.pts, &[])?;
                // champ de longueur sur 16 bits, compte apres lui (6 octets)
                if empty.len() - 6 + d.size() > 0xFFFF { return Err(bad("PES trop long")); }
                items.push(Item { deadline: a.pts * 300, kind: Kind::Audio { ext }, stream: s as u16, idx: k as u32, packets: count(empty, d.size()) });
            }
        }
    }
    for (s, t) in subs.iter().enumerate() {
        for (k, sp) in t.specs.iter().enumerate() {
            let packets = count(crate::pgs::build_pg_pes(sp)?, 0);
            items.push(Item { deadline: sp.dts.unwrap_or(sp.pts) * 300, kind: Kind::Sub, stream: s as u16, idx: k as u32, packets });
        }
    }
    items.sort_by_key(|x| (x.deadline, x.kind == Kind::Video)); // « a » avant « v », tri stable
    let sections = [make_pat(p.pmt_pid), make_pmt(pmt_streams, p.pcr_pid), make_sit(p.peak_rate)];
    let (mut lead, margin) = (p.lead_s * 27_000_000.0, p.margin_s * 27_000_000.0);
    let (pcr_i, psi_i) = (p.pcr_interval_s * 27e6, p.psi_interval_s * 27e6);
    // essais a blanc : l'avance grandit jusqu'a ce que tout arrive a temps
    let mut found = false;
    for _ in 0..40 {
        let late = schedule(&items, dt, lead, pcr_i, psi_i, margin, |_, _| Ok(()), |_, _| {})?;
        if late <= 0.0 {
            found = true;
            break;
        }
        lead += late + 27_000.0;
    }
    if !found { return Err(bad("debit d'arrivee insuffisant pour tenir les heures de decodage")); }

    // ecriture
    let (mut written, mut t_last) = (0usize, 0.0f64);
    let (mut pcr_count, mut pcr_last, mut pcr_gap) = (0usize, None::<i64>, 0.0f64);
    let mut emit = |t: f64, pkt: &[u8]| -> Result<(), Error> {
        let ats = (t as i64) & 0x3FFF_FFFF;
        out.write_all(&(ats as u32).to_be_bytes())?;
        out.write_all(pkt)?;
        written += 1;
        t_last = t;
        Ok(())
    };
    let psi_pids = [0u16, p.pmt_pid, 0x1F];
    // PES en cours d'ecriture, son PID ; compteur de continuite de chaque PID ; une fenetre de lecture pour la video et par piste audio
    let (mut pes, mut pid): (Vec<u8>, u16) = (Vec::new(), 0);
    let mut ccs: std::collections::HashMap<u16, u8> = std::collections::HashMap::new();
    let mut cv = Cursor::default();
    let mut ca: Vec<Cursor> = audios.iter().map(|_| Cursor::default()).collect();
    // tampon video : octets arrives et pas encore decodes, estimes aux heures de decodage
    let mut ev: Vec<(f64, i64)> = Vec::with_capacity(video.len() * 2);
    schedule(&items, dt, lead, pcr_i, psi_i, margin, |t, slot| match slot {
        Slot::Pcr => {
            let ti = t as i64;
            if let Some(l) = pcr_last { pcr_gap = pcr_gap.max((ti - l) as f64 / 27000.0); }
            pcr_last = Some(ti);
            pcr_count += 1;
            emit(t, &pcr_packet(ti as u64))
        }
        Slot::Psi(k, cc) => emit(t, &psi_packet(psi_pids[k], &sections[k], cc)),
        Slot::Pkt(i, k) => {
            if k == 0 {
                let (s, n) = (items[i].stream as usize, items[i].idx as usize);
                (pid, pes) = match items[i].kind {
                    Kind::Video => {
                        let v = &video[n];
                        (p.video_pid, build_pes(STREAM_ID_VIDEO, v.pts, v.dts, store.get(&v.data, &mut cv)?)?)
                    }
                    Kind::Audio { ext } => {
                        let a = &audios[s].1[n];
                        let d = store.get(if ext { &a.ext } else { &a.data }, &mut ca[s])?;
                        (audios[s].0, audio_pes(styles[s], ext, !a.ext.is_blank(), a.pts, d)?)
                    }
                    Kind::Sub => (subs[s].pid, crate::pgs::build_pg_pes(&subs[s].specs[n])?),
                };
            }
            let cc = ccs.entry(pid).or_insert(0);
            let pkt = pes_packet(pid, k == 0, *cc, &pes[k * PAYLOAD..((k + 1) * PAYLOAD).min(pes.len())]);
            *cc = (*cc + 1) & 15;
            emit(t, &pkt)
        }
    }, |i, t| if items[i].kind == Kind::Video { ev.push((t, video[items[i].idx as usize].data.size() as i64)); })?;
    let mut t_end = t_last + dt;
    while written % 32 != 0 {
        out.write_all(&(((t_end as i64) & 0x3FFF_FFFF) as u32).to_be_bytes())?;
        out.write_all(&null_packet())?;
        written += 1;
        t_end += dt;
    }
    ev.extend(items.iter().filter(|it| it.kind == Kind::Video).map(|it| (it.deadline as f64, -(video[it.idx as usize].data.size() as i64))));
    ev.sort_by(|a, b| a.0.total_cmp(&b.0).then((-a.1).cmp(&(-b.1))));
    let (mut occ, mut peak) = (0i64, 0i64);
    for (_, d) in &ev {
        occ += d;
        peak = peak.max(occ);
    }
    Ok(MuxStats {
        paquets: written, octets: written * 192, avance_s: lead / 27e6, debit_pic_mbps: rate as f64 * 8.0 / 1e6,
        ecart_pcr_max_ms: pcr_gap, tampon_video_max_octets: peak, pcr: pcr_count,
    })
}
