//! Place l'icone (`assets/icone.ico`, dessinee par `assets/icone.py`) dans le programme Windows, pour l'explorateur, les raccourcis
//! et la barre des taches. Le fichier de ressources est ecrit ici directement : ni compilateur de ressources ni dependance.
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icone.ico");
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    // l'editeur de liens de Microsoft accepte un .res tel quel ; ailleurs, seule la fenetre a son icone
    if env("CARGO_CFG_TARGET_OS") != "windows" || env("CARGO_CFG_TARGET_ENV") != "msvc" { return; }
    let ico = std::fs::read("assets/icone.ico").expect("assets/icone.ico");
    let out = PathBuf::from(env("OUT_DIR")).join("icone.res");
    std::fs::write(&out, resources(&ico)).expect("icone.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// Ressource `kind` numero `id` au format .res.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes()); // taille de l'en-tete
    for v in [0xFFFF, kind, 0xFFFF, id] { out.extend(v.to_le_bytes()); }
    // version des donnees, options memoire, langue neutre, version, caracteristiques
    out.extend([0; 16]);
    out.extend(data);
    while out.len() % 4 != 0 { out.push(0); }
}

/// Un .ico : en-tete de 6 octets, puis 16 octets par image dont les 8 derniers sont la taille et la position. Dans un programme, chaque
/// image est une ressource a part et la position devient le numero de cette ressource.
fn resources(ico: &[u8]) -> Vec<u8> {
    let u32_at = |o: usize| u32::from_le_bytes(ico[o..o + 4].try_into().unwrap()) as usize;
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut out = Vec::new();
    resource(&mut out, 0, 0, &[]); // entree vide exigee en tete du fichier
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = 6 + 16 * i as usize;
        let (len, at) = (u32_at(e + 8), u32_at(e + 12));
        resource(&mut out, RT_ICON, i + 1, &ico[at..at + len]);
        group.extend(&ico[e..e + 12]);
        group.extend((i + 1).to_le_bytes());
    }
    resource(&mut out, RT_GROUP_ICON, 1, &group);
    out
}
