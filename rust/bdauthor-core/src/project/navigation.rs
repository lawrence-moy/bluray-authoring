//! Navigation du disque : playlists des videos, « Tout lire », sequence d'ouverture, objets de navigation, index, sons.
use super::pages::{clip_params, with_ig, Idle, Look, MainPages, Numbers, R_AUDIO, R_RETURN};
use super::videos::cache_key;
use super::{add_clip, bad, cached_clip, BuildEnv, Result};
use crate::disc::DiscWriter;
use crate::ffmpeg::{self, Error};
use crate::i18n::tr;
use crate::mobj::{ADD_RI_INSN, CMP_EQ_RI_INSN, CMP_LT_RI_INSN, Command, MovieObject, MovieObjectBdmv, GOTO_INSN, JUMP_TITLE_INSN, JUMP_TITLE_REG_INSN, MOVE_RI_INSN, MOVE_RR_INSN, NOP_INSN, PLAY_PL_INSN, PLAY_PL_PM_INSN};
use crate::nav::{make_index, make_playlist, make_playlist_multi, AudioStn, PlaylistParams};
use crate::json::Value;
use crate::trf;
use std::collections::BTreeMap;

/// Registre ou une page a lancement automatique compte les passages du fond de menu depuis son affichage.
const R_IDLE: u32 = 3;

/// Ecrit tout ce qui relie les clips. `popups` : clip IG et instant du menu pop-up de chaque video qui en a un.
pub(super) fn write(look: &Look, main: &MainPages, popups: &BTreeMap<usize, (u32, u64)>, next: &mut Numbers, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<()> {
    let params = video_playlists(look, popups, files)?;
    let play_all = match look.titles.play_all {
        Some(_) => {
            let pl = next.take_playlist();
            files.insert(format!("PLAYLIST/{pl:05}.mpls"), make_playlist_multi(&params))?;
            Some(pl)
        }
        None => None,
    };
    let intro = opening(look, next, files, env)?;
    if !main.animated.is_empty() {
        let bytes: u64 = main.animated.iter().filter_map(|num| files.stream_len(&format!("STREAM/{num:05}.m2ts"))).sum();
        (env.log)(&trf!("animated or sound menu backgrounds: {} clip(s), {} MB in total", main.animated.len(), format!("{:.0}", bytes as f64 / 1e6)));
    }
    objects(look, &main.idle, play_all, intro, files)?;
    menu_sounds(look, files, env)
}

/// Playlist de chaque video, avec ses reperes et son menu pop-up.
fn video_playlists(look: &Look, popups: &BTreeMap<usize, (u32, u64)>, files: &mut DiscWriter) -> Result<Vec<PlaylistParams>> {
    let mut out = Vec::new();
    for (i, sc) in look.videos.scans.iter().enumerate() {
        if sc.audio_codes.is_empty() { return bad(trf!("video {} has no usable audio track", i + 1)); }
        let (langs, marks) = (&look.videos.audio_langs[i], &look.titles.marks[i]);
        let stns: Vec<AudioStn> = sc.audio_codes.iter().enumerate().map(|(k, &(pid, coding, fmt_rate))| {
            AudioStn { pid, coding, fmt_rate, lang: langs.get(k).or(langs.last()).copied().unwrap_or(look.job.lang) }
        }).collect();
        let mut pp = PlaylistParams {
            audio: Some(stns[0]), more_audio: stns[1..].to_vec(),
            pg: look.videos.pg[i].clone(), marks: if marks.is_empty() { None } else { Some(marks.clone()) },
            ..clip_params(i as u32, sc)
        };
        // menu pop-up de la video : SubPath de type 3 et entree IG dans la table des flux
        if let Some(&(num, pts)) = popups.get(&i) { pp = PlaylistParams { ig_lang: look.job.lang, ..with_ig(pp, num, pts) }; }
        files.insert(format!("PLAYLIST/{i:05}.mpls"), make_playlist(&pp))?;
        out.push(pp);
    }
    Ok(out)
}

/// Sequence d'ouverture : une video jouee a l'insertion du disque, avant l'accueil. Retourne sa playlist.
fn opening(look: &Look, next: &mut Numbers, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<Option<u32>> {
    let job = look.job;
    let Some(name) = job.menu("intro").and_then(Value::as_str).filter(|f| !f.is_empty()) else { return Ok(None) };
    let (src, lang) = (job.path(name), job.lang);
    (env.log)(&trf!("opening sequence {} ...", name));
    let info = ffmpeg::probe(env.tools, &src)?;
    let cache_file = match &job.cache_dir { Some(d) => Some(d.join(format!("{}.m2ts", cache_key(&src, lang, &job.eopts, &info)?))), None => None };
    let clip = cached_clip(files, cache_file, |f| {
        crate::film::make_film_file(env.tools, &src, &[lang], &[], &job.eopts, None, &mut |_| {}, env.cancel, f).map(|_| ())
    })?;
    let num = next.take_background();
    let sc = add_clip(files, num, &clip, &[lang], &[])?;
    let &(pid, coding, fmt_rate) = sc.audio_codes.first().ok_or_else(|| Error::Format(tr("opening sequence without audio").into()))?;
    let pl = next.take_playlist();
    files.insert(format!("PLAYLIST/{pl:05}.mpls"), make_playlist(&PlaylistParams { audio: Some(AudioStn { pid, coding, fmt_rate, lang }), ..clip_params(num, &sc) }))?;
    Ok(Some(pl))
}

fn play(pl: u32) -> Command { Command::new(PLAY_PL_INSN, pl, 0) }

/// Objets de navigation (un par titre, dans l'ordre de `Titles`) et index.
fn objects(look: &Look, idle: &[Option<Idle>], play_all: Option<u32>, intro: Option<u32>, files: &mut DiscWriter) -> Result<()> {
    let t = look.titles;
    let jump_back = Command::new(JUMP_TITLE_REG_INSN, R_RETURN, 0);
    // debut d'une video : piste audio de la langue retenue par un bouton (R_AUDIO), si cette video en a une ; sinon le lecteur
    // garde son choix habituel. Chaque video ayant ses propres langues, le numero d'une langue peut differer d'une video a l'autre.
    let with_audio = |v: usize, cmds: Vec<Command>| -> MovieObject {
        let ids = Some(look.tracks.audio_ids(v)).filter(|ids| ids.len() > 1).unwrap_or(&[]);
        let select = ids.iter().enumerate().flat_map(|(k, id)| [Command::new(CMP_EQ_RI_INSN, R_AUDIO, *id), crate::mobj::set_audio_stream(k)]);
        MovieObject::new(select.chain(cmds).collect())
    };
    let mut objs = vec![MovieObject::new(vec![Command::new(JUMP_TITLE_INSN, t.page(t.home), 0)])]; // 0 : Top Menu -> accueil
    for v in 0..t.videos { objs.push(with_audio(v, vec![play(v as u32), jump_back])); }
    for (k, auto) in idle.iter().enumerate() { objs.push(page_object((t.videos + k) as u32, auto.as_ref())); }
    for &v in t.from_mark.keys() {
        objs.push(with_audio(v, vec![
            Command::new(MOVE_RR_INSN, 10, 0), Command::new(MOVE_RI_INSN, 0, 0), Command::new(PLAY_PL_PM_INSN, v as u32, 10), jump_back,
        ]));
    }
    // « Tout lire » : la langue est choisie d'apres les pistes de la premiere video
    if let Some(pl) = play_all { objs.push(with_audio(0, vec![play(pl), jump_back])); }
    if objs.len() != t.total as usize + 1 { return bad(tr("navigation objects: unexpected numbering")); }
    let first_play = match intro {
        Some(pl) => {
            objs.push(MovieObject::new(vec![play(pl), Command::new(JUMP_TITLE_INSN, 0, 0)]));
            (objs.len() - 1) as u16
        }
        None => 0,
    };
    files.insert("MovieObject.bdmv".into(), MovieObjectBdmv { version: "0100".into(), objects: objs }.pack())?;
    let title_objs: Vec<u16> = (1..=t.total as u16).collect();
    files.insert("index.bdmv".into(), make_index(first_play, 0, &title_objs, crate::disc::MAKER))?;
    Ok(())
}

/// Objet d'une page de menu : son fond est rejoue sans fin (playlist `pl`).
fn page_object(pl: u32, auto: Option<&Idle>) -> MovieObject {
    let nop = Command::new(NOP_INSN, 0, 0);
    let Some((loops, cmds)) = auto else {
        return MovieObject::new(vec![play(pl), nop, nop, nop, Command::new(GOTO_INSN, 0, 0)]);
    };
    // page a lancement automatique : compteur remis a zero a l'arrivee, +1 a chaque passage du fond ; tant qu'il est sous la
    // limite on rejoue le fond, sinon on execute les commandes du bouton choisi
    let mut c = vec![
        Command::new(MOVE_RI_INSN, R_IDLE, 0),
        play(pl), nop, nop, nop,
        Command::new(ADD_RI_INSN, R_IDLE, 1),
        Command::new(CMP_LT_RI_INSN, R_IDLE, *loops),
        Command::new(GOTO_INSN, 1, 0),
    ];
    c.extend(cmds.iter().copied());
    c.push(Command::new(GOTO_INSN, 1, 0));
    MovieObject::new(c)
}

/// Sons des menus (AUXDATA/sound.bdmv).
fn menu_sounds(look: &Look, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<()> {
    let ids = &look.menus.sounds;
    if ids.is_empty() { return Ok(()); }
    let mut by_id: Vec<(&String, u8)> = ids.iter().map(|(f, k)| (f, *k)).collect();
    by_id.sort_by_key(|x| x.1);
    let mut sounds = Vec::new();
    for (f, _) in by_id {
        let path = look.job.path(f);
        if !path.is_file() { return bad(trf!("menu sound not found: {}", f)); }
        sounds.push(ffmpeg::decode_menu_sound(env.tools, &path)?);
    }
    let data = crate::sound::make_sound_bdmv(&sounds);
    (env.log)(&trf!("menu sounds: {} sound(s), {} s in total, {} KB", sounds.len(), format!("{:.1}", sounds.iter().map(|s| s.seconds()).sum::<f64>()), format!("{:.0}", data.len() as f64 / 1024.0)));
    files.insert("AUXDATA/sound.bdmv".into(), data)?;
    Ok(())
}
