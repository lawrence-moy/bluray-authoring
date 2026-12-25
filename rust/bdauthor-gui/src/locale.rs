//! Langues preferees de l'utilisateur d'apres le systeme, et choix de la langue de l'interface parmi celles disponibles.
//!
//! * Windows : langues d'affichage du compte (`GetUserPreferredUILanguages`) ;
//! * macOS : liste « Langues preferees » des reglages (`defaults read -g AppleLanguages` : une application lancee du Finder n'a pas de
//!   variable d'environnement de langue) ;
//! * Linux et autres : variables `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG`, avec les regles de gettext.
use std::sync::OnceLock;

/// Langues preferees, la premiere d'abord (« fr-FR », « en »...) ; vide si le systeme ne dit rien. Lues une seule fois.
pub fn preferred() -> &'static [String] {
    static L: OnceLock<Vec<String>> = OnceLock::new();
    L.get_or_init(|| {
        let l = if cfg!(windows) { windows_languages() } else if cfg!(target_os = "macos") { mac_languages() } else { vec![] };
        if l.is_empty() { from_env(|k| std::env::var(k).ok()) } else { l }
    })
}

#[cfg(windows)]
fn windows_languages() -> Vec<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserPreferredUILanguages(flags: u32, count: *mut u32, buffer: *mut u16, len: *mut u32) -> i32;
    }
    const MUI_LANGUAGE_NAME: u32 = 8;
    let (mut n, mut len) = (0u32, 0u32);
    // premier appel : taille necessaire ; second : noms separes par des zeros
    // SAFETY : sans tampon, la fonction n'ecrit que `n` et `len`
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut n, std::ptr::null_mut(), &mut len) } == 0 { return vec![]; }
    let mut buf = vec![0u16; len as usize];
    // SAFETY : `buf` a bien `len` elements
    if unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut n, buf.as_mut_ptr(), &mut len) } == 0 { return vec![]; }
    buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

#[cfg(not(windows))]
fn windows_languages() -> Vec<String> { vec![] }

fn mac_languages() -> Vec<String> {
    let out = std::process::Command::new("/usr/bin/defaults").args(["read", "-g", "AppleLanguages"]).output();
    out.ok().filter(|o| o.status.success()).map(|o| parse_defaults(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

/// Liste ecrite par `defaults` : un nom par ligne entre parentheses, avec ou sans guillemets.
fn parse_defaults(t: &str) -> Vec<String> {
    t.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | '"')).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Regles de gettext : `LC_ALL`, sinon `LC_MESSAGES`, sinon `LANG` ; `LANGUAGE` (liste separee par « : ») passe devant, sauf si la
/// langue du systeme est « C ».
fn from_env(get: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let set = |k: &str| get(k).filter(|v| !v.trim().is_empty());
    let Some(main) = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(set) else { return vec![] };
    let mut l = vec![];
    if normal(&main) != "en" || main.trim().to_ascii_lowercase().starts_with("en") {
        l.extend(set("LANGUAGE").unwrap_or_default().split(':').filter(|s| !s.trim().is_empty()).map(String::from));
    }
    l.push(main);
    l
}

/// « fr_FR.UTF-8@euro » -> « fr-fr » ; « C » et « POSIX » : textes d'origine des programmes, donc l'anglais.
fn normal(tag: &str) -> String {
    let t = tag.split(['.', '@']).next().unwrap_or("").trim().replace('_', "-").to_ascii_lowercase();
    if t == "c" || t == "posix" { "en".into() } else { t }
}

/// Langue de `available` qui convient le mieux aux preferences : pour chacune dans l'ordre, la meme exactement, sinon la meme langue
/// d'un autre pays. L'anglais si aucune ne convient.
pub fn choose(preferred: &[String], available: &[String]) -> String {
    let base = |t: &str| t.split('-').next().unwrap_or("").to_string();
    for p in preferred.iter().map(|p| normal(p)).filter(|p| !p.is_empty()) {
        let same = available.iter().find(|a| normal(a) == p);
        // la langue sans pays (« pt ») avant celle d'un autre pays (« pt-BR » pour « pt-PT »)
        let near = || available.iter().find(|a| normal(a) == base(&p)).or_else(|| available.iter().find(|a| base(&normal(a)) == base(&p)));
        if let Some(a) = same.or_else(near) { return a.clone(); }
    }
    "en".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(l: &[&str]) -> Vec<String> { l.iter().map(|s| s.to_string()).collect() }

    #[test]
    fn the_best_available_language_is_chosen() {
        let have = list(&["en", "fr", "pt-BR", "zh_TW", "zh_CN"]);
        for (want, got) in [
            (&["fr-FR", "en-US"][..], "fr"), (&["fr_CA.UTF-8"], "fr"), (&["en-GB", "fr"], "en"),
            // langue absente : la preference suivante, sinon l'anglais
            (&["de-DE", "fr-FR"], "fr"), (&["de-DE"], "en"), (&[], "en"), (&["C.UTF-8", "fr"], "en"),
            (&["pt-PT"], "pt-BR"), (&["zh-CN"], "zh_CN"), (&["frp"], "en"),
        ] {
            assert_eq!(choose(&list(want), &have), got, "{want:?}");
        }
    }

    #[test]
    fn linux_variables_follow_gettext() {
        let env = |v: &'static [(&str, &str)]| from_env(move |k| v.iter().find(|(n, _)| *n == k).map(|(_, x)| x.to_string()));
        assert_eq!(env(&[("LANG", "fr_FR.UTF-8")]), ["fr_FR.UTF-8"]);
        assert_eq!(env(&[("LANG", "fr_FR.UTF-8"), ("LC_ALL", ""), ("LC_MESSAGES", "en_US.UTF-8")]), ["en_US.UTF-8"]);
        assert_eq!(env(&[("LANG", "en_US.UTF-8"), ("LANGUAGE", "fr:en")]), ["fr", "en", "en_US.UTF-8"]);
        assert_eq!(env(&[("LANG", "C"), ("LANGUAGE", "fr")]), ["C"]);
        assert!(env(&[]).is_empty());
    }

    #[test]
    fn mac_list_is_read() {
        assert_eq!(parse_defaults("(\n    \"fr-FR\",\n    \"en-US\",\n    de\n)\n"), ["fr-FR", "en-US", "de"]);
        assert!(parse_defaults("(\n)\n").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_its_languages() {
        let l = windows_languages();
        println!("{l:?}");
        assert!(!l.is_empty() && l.iter().all(|t| t.len() >= 2 && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')), "{l:?}");
    }
}
