//! Ecriture du disque au fil de la construction.
use bdauthor_core::disc::DiscWriter;
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("bdauthor_disc_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn names(d: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn finished_disc_has_streams_backups_and_no_leftover() {
    let out = dir("fini");
    let mut w = DiscWriter::new(&out).unwrap();
    w.insert("STREAM/00000.m2ts".into(), vec![1; 192]).unwrap();
    // le clip est sur le disque tout de suite, pas encore a sa place definitive
    assert!(!out.join("BDMV").exists());
    w.insert("PLAYLIST/00000.mpls".into(), vec![2]).unwrap();
    w.insert("AUXDATA/sound.bdmv".into(), vec![3]).unwrap();
    assert_eq!((w.stream_len("STREAM/00000.m2ts"), w.stream_len("STREAM/00001.m2ts"), w.total_stream_bytes()), (Some(192), None, 192));
    w.finish().unwrap();
    assert_eq!(names(&out), ["BDMV", "CERTIFICATE"]);
    assert_eq!(names(&out.join("BDMV")), ["AUXDATA", "BACKUP", "BDJO", "JAR", "META", "PLAYLIST", "STREAM"]);
    assert_eq!(names(&out.join("BDMV/BACKUP")), ["PLAYLIST"]);
    assert_eq!(std::fs::read(out.join("BDMV/STREAM/00000.m2ts")).unwrap(), vec![1; 192]);
    std::fs::remove_dir_all(&out).unwrap();
}

#[test]
fn abandoned_build_keeps_the_previous_disc() {
    let out = dir("abandon");
    // dossier cree pour rien : retire
    let mut w = DiscWriter::new(&out).unwrap();
    w.insert("STREAM/00000.m2ts".into(), vec![1]).unwrap();
    drop(w);
    assert!(!out.exists());
    // ancien disque : intact apres un abandon, remplace par une construction reussie
    let clip = out.join("BDMV/STREAM/00000.m2ts");
    std::fs::create_dir_all(clip.parent().unwrap()).unwrap();
    std::fs::write(&clip, b"ancien").unwrap();
    // reste d'une construction interrompue brutalement
    std::fs::create_dir_all(out.join(".bdauthor_construction/STREAM")).unwrap();
    std::fs::write(out.join(".bdauthor_construction/STREAM/00009.m2ts"), b"reste").unwrap();
    let mut w = DiscWriter::new(&out).unwrap();
    w.insert("STREAM/00000.m2ts".into(), b"nouveau".to_vec()).unwrap();
    drop(w);
    assert_eq!((names(&out), std::fs::read(&clip).unwrap()), (vec!["BDMV".to_string()], b"ancien".to_vec()));
    let mut w = DiscWriter::new(&out).unwrap();
    w.insert("STREAM/00000.m2ts".into(), b"nouveau".to_vec()).unwrap();
    w.finish().unwrap();
    assert_eq!((names(&out.join("BDMV/STREAM")), std::fs::read(&clip).unwrap()), (vec!["00000.m2ts".to_string()], b"nouveau".to_vec()));
    std::fs::remove_dir_all(&out).unwrap();
}

#[test]
fn clip_files_are_moved_or_copied() {
    let (out, cache) = (dir("fichiers"), dir("fichiers_cache"));
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("c.m2ts"), [1; 192]).unwrap();
    let mut w = DiscWriter::new(&out).unwrap();
    let made = w.work_path("clip.m2ts");
    std::fs::write(&made, [2; 384]).unwrap();
    std::fs::write(w.work_path("reste.m2ts"), [3; 9]).unwrap();
    w.insert_clip("STREAM/00000.m2ts".into(), &cache.join("c.m2ts")).unwrap();
    w.insert_clip("STREAM/00001.m2ts".into(), &made).unwrap();
    // le fichier du cache reste, celui de travail est deplace
    assert!(cache.join("c.m2ts").exists() && !made.exists());
    assert_eq!((w.stream_len("STREAM/00000.m2ts"), w.total_stream_bytes()), (Some(192), 576));
    w.finish().unwrap();
    assert_eq!((names(&out), names(&out.join("BDMV/STREAM"))), (vec!["BDMV".to_string(), "CERTIFICATE".into()], vec!["00000.m2ts".to_string(), "00001.m2ts".into()]));
    std::fs::remove_dir_all(&out).unwrap();
    std::fs::remove_dir_all(&cache).unwrap();
}

#[test]
fn files_of_the_previous_disc_are_removed() {
    let build = |out: &PathBuf, clips: &[&str], sound: bool, maker: &[u8]| {
        let mut w = DiscWriter::new(out).unwrap();
        for c in clips {
            w.insert(format!("STREAM/{c}.m2ts"), vec![1]).unwrap();
            w.insert(format!("CLIPINF/{c}.clpi"), vec![2]).unwrap();
            w.insert(format!("PLAYLIST/{c}.mpls"), vec![3]).unwrap();
        }
        if sound { w.insert("AUXDATA/sound.bdmv".into(), vec![4]).unwrap(); }
        w.insert("index.bdmv".into(), maker.to_vec()).unwrap();
        w.finish().unwrap();
    };
    let out = dir("restes");
    build(&out, &["00000", "00001", "00002"], true, b"..bdauthor..");
    // un fichier etranger n'est pas touche
    std::fs::write(out.join("BDMV/STREAM/notes.txt"), b"x").unwrap();
    build(&out, &["00000"], false, b"..bdauthor..");
    let b = out.join("BDMV");
    assert_eq!(names(&b.join("STREAM")), ["00000.m2ts", "notes.txt"]);
    for d in ["CLIPINF", "BACKUP/CLIPINF"] { assert_eq!(names(&b.join(d)), ["00000.clpi"]); }
    for d in ["PLAYLIST", "BACKUP/PLAYLIST"] { assert_eq!(names(&b.join(d)), ["00000.mpls"]); }
    assert!(names(&b.join("AUXDATA")).is_empty());
    std::fs::remove_dir_all(&out).unwrap();
    // disque d'un autre logiciel : rien n'est retire
    build(&out, &["00000", "00001"], false, b"autre");
    build(&out, &["00000"], false, b"..bdauthor..");
    assert_eq!(names(&b.join("STREAM")), ["00000.m2ts", "00001.m2ts"]);
    std::fs::remove_dir_all(&out).unwrap();
}
