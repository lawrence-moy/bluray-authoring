//! Verificateur de coherence des menus : le projet vu comme un graphe (pages, boutons, videos, retours apres lecture).
//!
//! Complete les controles par page (`PageDesign::validate`) et ceux du dossier BDMV (`check`) par ce qui ne se voit qu'a
//! l'echelle du disque : pages inaccessibles depuis l'accueil, videos qu'aucun bouton ne lance, retours vers une page supprimee,
//! boucles de lancement automatique, boutons injoignables a la telecommande, chapitres, langues, boutons en double.
//! Les menus pop-up sont suivis de la meme facon, a partir des videos ou l'on peut les ouvrir (voir `check_popups`).
//! Les boutons et leurs voisins sont ceux du disque (`editor::buttons_at`, meme regle que le constructeur).
use crate::design::{PageDesign, Popup, SlotReturn, SubChoice, Target};
use crate::action::{resolve, ButtonAction, Place as At, Step};
use crate::editor::{buttons_at, page_set, video_title, MenuId, SimButton};
use crate::i18n::tr;
use crate::model::ProjectModel;
use crate::trf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity { Error, Warning, Info }

/// Regle qui a produit un constat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule { Reach, Orphan, Return, AutoLoop, Arrows, Chapters, Languages, Duplicates }

impl Rule {
    pub fn label(self) -> &'static str {
        match self {
            Rule::Reach => tr("accessibility"),
            Rule::Orphan => tr("orphan videos"),
            Rule::Return => tr("return after playback"),
            Rule::AutoLoop => tr("automatic launch"),
            Rule::Arrows => tr("arrow navigation"),
            Rule::Chapters => tr("chapters"),
            Rule::Languages => tr("languages"),
            Rule::Duplicates => tr("duplicates"),
        }
    }
}

/// Ce que vise un constat : une page d'un menu, un element d'une page (indice dans `PageDesign::items`), une video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place { Page(MenuId, usize), Item(MenuId, usize, usize), Video(usize) }

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub severity: Severity,
    pub rule: Rule,
    pub msg: String,
    pub place: Place,
}

/// Ou mene un bouton. `Page` : page du meme menu. Dans un pop-up seulement : `Chapter` (la video en cours reprend a ce chapitre, ou
/// au debut), `Close` et `MainMenu`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dest { Page(usize), Video(usize), PlayAll, Chapter(Option<u32>), Close, MainMenu }

/// Sortie d'une page (carte du disque) ; `auto_s` : lancee automatiquement au bout de ce delai.
#[derive(Debug, Clone, PartialEq)]
pub struct Exit { pub dest: Dest, pub auto_s: Option<u32> }

#[derive(Debug, Clone, PartialEq)]
pub struct PageNode { pub name: String, pub reachable: bool, pub exits: Vec<Exit> }

/// Video sur la carte : pages qui la lancent (« Tout lire » compris), pages ou l'on revient a la fin, et videos dont le pop-up la
/// lance. `played` : on peut la lancer en partant de l'accueil.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoNode { pub title: String, pub from: Vec<usize>, pub returns: Vec<usize>, pub from_popups: Vec<usize>, pub played: bool }

/// Menu pop-up sur la carte : videos ou il s'ouvre, et ses pages.
#[derive(Debug, Clone, PartialEq)]
pub struct PopupNode { pub menu: MenuId, pub videos: Vec<usize>, pub pages: Vec<PageNode> }

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Report {
    /// Du plus grave au moins grave.
    pub findings: Vec<Finding>,
    pub pages: Vec<PageNode>,
    pub videos: Vec<VideoNode>,
    pub popups: Vec<PopupNode>,
    /// page d'accueil (ouverture du disque et touche Menu)
    pub home: usize,
    /// aucune page : le menu sera genere a la construction
    pub generated: bool,
}

impl Report {
    pub fn count(&self, s: Severity) -> usize { self.findings.iter().filter(|f| f.severity == s).count() }
}

fn mmss(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Nom d'une page : le sien, sinon « Page N » ; celles d'un pop-up le disent.
pub fn page_name(m: &ProjectModel, menu: MenuId, k: usize) -> String {
    let name = match page_set(&m.designs, menu).get(k).map(|d| d.name.trim()).filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None => trf!("Page {}", k + 1),
    };
    match menu {
        MenuId::Main => name,
        MenuId::Popup => trf!("{} (pop-up)", name),
        MenuId::PopupOf(v) => trf!("{} (pop-up of video {})", name, v + 1),
    }
}

/// Nom d'un element, entre guillemets : le sien, son texte, sa video, sinon « element N ».
pub fn item_name(m: &ProjectModel, menu: MenuId, page: usize, idx: usize) -> String {
    use crate::design::Kind;
    let Some(it) = page_set(&m.designs, menu).get(page).and_then(|d| d.items.get(idx)) else { return trf!("item {}", idx + 1) };
    let short = |s: &str| {
        let line = s.lines().next().unwrap_or("").trim();
        if line.chars().count() > 40 { format!("{}…", line.chars().take(39).collect::<String>()) } else { line.to_string() }
    };
    let name = if !it.name.trim().is_empty() {
        short(&it.name)
    } else {
        match &it.kind {
            Kind::Nav { text, action, .. } => if text.trim().is_empty() { action.default_text().to_string() } else { short(text) },
            Kind::Text { text, .. } => short(text),
            Kind::Slot { label, chapter, .. } if menu.is_popup() && label.trim().is_empty() => match chapter {
                Some(r) => trf!("chapter {}", r),
                None => tr("start of the video").to_string(),
            },
            Kind::Slot { label, video, start, .. } if label.trim().is_empty() => match (video, start) {
                (Some(v), Some(t)) if *v < m.videos.len() => format!("{} {}", video_title(m, *v), mmss(*t)),
                (Some(v), None) if *v < m.videos.len() => video_title(m, *v),
                _ => String::new(),
            },
            Kind::Slot { label, .. } => short(label),
            _ => String::new(),
        }
    };
    if name.is_empty() { trf!("item {}", idx + 1) } else { format!("« {name} »") }
}

fn video_name(m: &ProjectModel, v: usize) -> String { trf!("video {} « {} »", v + 1, video_title(m, v)) }

/// Liste lisible de videos (« les videos 2 et 3 »).
fn videos_list(v: &[usize]) -> String {
    let n: Vec<String> = v.iter().map(|x| (x + 1).to_string()).collect();
    match n.len() {
        0 => String::new(),
        1 => trf!("video {}", n[0]),
        _ => trf!("videos {} and {}", n[..n.len() - 1].join(", "), n[n.len() - 1]),
    }
}

/// Effet d'un bouton : ou il mene, et la page affichee a la fin de la lecture qu'il lance.
type Effect = (Option<Dest>, Option<usize>);
fn effect(b: &SimButton, at: &At) -> Effect {
    match resolve(b.action, b.ret, at) {
        Step::Page(q) => (Some(Dest::Page(q)), None),
        Step::Play { video, back, .. } => (Some(Dest::Video(video)), Some(back.page(at.home))),
        Step::PlayAll { back } => (Some(Dest::PlayAll), Some(back.page(at.home))),
        Step::Seek(r) => (Some(Dest::Chapter(r)), None),
        Step::ClosePopup => (Some(Dest::Close), None),
        Step::MainMenu => (Some(Dest::MainMenu), None),
        Step::Stay | Step::Missing => (None, None),
    }
}

/// Pages ou l'on peut se trouver apres ce bouton (destination, ou retour apres la lecture).
fn next_pages(d: Option<Dest>, ret: Option<usize>) -> Vec<usize> {
    match d {
        Some(Dest::Page(q)) => vec![q],
        Some(Dest::Video(_) | Dest::PlayAll) => ret.into_iter().collect(),
        _ => vec![],
    }
}

/// Boutons d'un menu et leurs effets, page par page. `chapters` : voir `action::Place`.
struct Menu<'a> { id: MenuId, pages: &'a [PageDesign], buttons: Vec<Vec<SimButton>>, effects: Vec<Vec<Effect>> }

impl<'a> Menu<'a> {
    fn new(m: &'a ProjectModel, id: MenuId, pages: &'a [PageDesign], home: usize, chapters: Option<usize>) -> Menu<'a> {
        let at = |page: usize| At { popup: id.is_popup(), page, pages: pages.len(), home, videos: m.videos.len(), chapters };
        let buttons: Vec<Vec<SimButton>> = pages.iter().enumerate().map(|(k, d)| buttons_at(d, &m.designs.style, &at(k))).collect();
        let effects = buttons.iter().enumerate().map(|(k, bs)| bs.iter().map(|b| effect(b, &at(k))).collect()).collect();
        Menu { id, pages, buttons, effects }
    }

    /// Pages ou l'on peut arriver depuis la page `start` (en revenant des videos lancees par le menu principal).
    fn reachable(&self, start: usize) -> Vec<bool> {
        let mut reach = vec![false; self.pages.len()];
        let mut todo = vec![start];
        reach[start] = true;
        while let Some(k) = todo.pop() {
            for q in self.effects[k].iter().flat_map(|&(d, r)| next_pages(d, r)) {
                if q < reach.len() && !reach[q] { reach[q] = true; todo.push(q); }
            }
        }
        reach
    }

    /// Pages et leurs sorties, pour la carte du disque.
    fn nodes(&self, m: &ProjectModel, reach: &[bool]) -> Vec<PageNode> {
        self.pages.iter().enumerate().map(|(k, page)| {
            // un pop-up n'a pas de lancement automatique
            let idle = page.idle.filter(|i| i.item != 0 && !self.id.is_popup());
            let mut exits: Vec<Exit> = Vec::new();
            for (b, e) in self.buttons[k].iter().zip(&self.effects[k]) {
                let Some(d) = e.0 else { continue };
                let auto = idle.filter(|i| page.items[b.item].id == i.item).map(|i| i.seconds);
                match exits.iter_mut().find(|e| e.dest == d) {
                    Some(e) => { if auto.is_some() { e.auto_s = auto; } }
                    None => exits.push(Exit { dest: d, auto_s: auto }),
                }
            }
            PageNode { name: page_name(m, self.id, k), reachable: reach[k], exits }
        }).collect()
    }
}

type Add<'a> = &'a mut dyn FnMut(Severity, Rule, Place, String);

/// Analyse le projet. `duration(v)` : duree de la video `v` en secondes, si elle est connue (sinon les departs de chapitre ne
/// sont pas compares a la fin de la video).
pub fn check(m: &ProjectModel, duration: &dyn Fn(usize) -> Option<f64>) -> Report {
    let np = m.designs.free.len();
    let n = m.videos.len();
    let mut out: Vec<Finding> = Vec::new();
    let mut add = |severity: Severity, rule: Rule, place: Place, msg: String| out.push(Finding { severity, rule, place, msg });
    if np == 0 {
        add(Severity::Info, Rule::Reach, Place::Page(MenuId::Main, 0), tr("No menu page: starter pages will be generated when the disc is built; nothing to check yet.").to_string());
        // les pages de depart lancent chaque video : les pop-up se verifient deja
        let p = check_popups(m, duration, 0, vec![true; n], &mut add);
        let videos = (0..n).map(|v| VideoNode { title: video_title(m, v), from: vec![], returns: vec![], from_popups: p.from[v].clone(), played: true }).collect();
        out.sort_by_key(|f| f.severity);
        return Report { findings: out, pages: vec![], videos, popups: p.nodes, home: 0, generated: true };
    }
    let home = match m.designs.home { Some(Target::Main(q)) if q < np => q, _ => 0 };
    let main = Menu::new(m, MenuId::Main, &m.designs.free, home, None);
    let (buttons, effects) = (&main.buttons, &main.effects);

    // 1. pages accessibles depuis l'accueil
    let reach = main.reachable(home);
    for q in (0..np).filter(|q| !reach[*q]) {
        add(Severity::Warning, Rule::Reach, Place::Page(MenuId::Main, q), trf!("Page « {} » cannot be reached: no button leads to it from the home page.", page_name(m, MenuId::Main, q)));
    }

    // 2. videos lancees (« Tout lire » lance toutes les videos), par le menu principal puis par les pop-up
    let mut from: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut returns: Vec<Vec<usize>> = vec![Vec::new(); n];
    // lancee seule (son pop-up peut s'ouvrir), et « Tout lire » (sans pop-up), depuis une page accessible
    let (mut alone, mut all) = (vec![false; n], false);
    for (k, effs) in effects.iter().enumerate() {
        for &(d, r) in effs {
            let vs: Vec<usize> = match d {
                Some(Dest::Video(v)) => { alone[v] |= reach[k]; vec![v] }
                Some(Dest::PlayAll) => { all |= reach[k]; (0..n).collect() }
                _ => vec![],
            };
            for v in vs {
                if !from[v].contains(&k) { from[v].push(k); }
                if let Some(r) = r { if !returns[v].contains(&r) { returns[v].push(r); } }
            }
        }
    }
    let popups = check_popups(m, duration, home, alone, &mut add);
    let played: Vec<bool> = popups.alone.iter().map(|a| *a || all || popups.play_all).collect();
    for v in (0..n).filter(|v| !played[*v]) {
        let msg = if !from[v].is_empty() {
            let pages: Vec<String> = from[v].iter().map(|k| page_name(m, MenuId::Main, *k)).collect();
            trf!("{}: only played from pages that cannot be reached ({}).", video_name(m, v), pages.join(", "))
        } else if !popups.from[v].is_empty() {
            trf!("{}: only played from pop-up menus that never open, or from pages of them that cannot be reached.", video_name(m, v))
        } else {
            trf!("{}: no button plays it.", video_name(m, v))
        };
        add(Severity::Warning, Rule::Orphan, Place::Video(v), msg);
    }

    // 3. retour vers une page supprimee
    for (k, bs) in buttons.iter().enumerate() {
        for b in bs {
            if let SlotReturn::Page(q) = b.ret {
                if q >= np && effects[k][bs.iter().position(|x| x.item == b.item).unwrap_or(0)].1.is_some() {
                    add(Severity::Warning, Rule::Return, Place::Item(MenuId::Main, k, b.item), trf!("{}: the return page no longer exists; playback returns to the thumbnail's page.", item_name(m, MenuId::Main, k, b.item)));
                }
            }
        }
    }

    // 4. boucles de lancement automatique : (page suivante, passe par une lecture, delai)
    let auto_next: Vec<Option<(usize, bool, u32)>> = (0..np).map(|k| {
        let idle = m.designs.free[k].idle?;
        let b = buttons[k].iter().position(|b| idle.item != 0 && m.designs.free[k].items[b.item].id == idle.item)?;
        let (d, r) = effects[k][b];
        let via_video = matches!(d, Some(Dest::Video(_) | Dest::PlayAll));
        next_pages(d, r).first().map(|q| (*q, via_video, idle.seconds))
    }).collect();
    let mut seen_cycles: Vec<Vec<usize>> = Vec::new();
    for start in 0..np {
        let mut path: Vec<usize> = Vec::new();
        let mut k = start;
        while let Some((q, _, _)) = auto_next[k] {
            if let Some(pos) = path.iter().position(|x| *x == k) {
                let cycle = path[pos..].to_vec();
                let mut key = cycle.clone();
                key.sort_unstable();
                if !seen_cycles.contains(&key) {
                    seen_cycles.push(key);
                    let video = cycle.iter().any(|c| auto_next[*c].is_some_and(|a| a.1));
                    let mut steps: Vec<String> = cycle.iter().map(|c| {
                        let (_, v, s) = auto_next[*c].unwrap();
                        if v { trf!("{} (auto {} s, plays a video)", page_name(m, MenuId::Main, *c), s) } else { trf!("{} (auto {} s)", page_name(m, MenuId::Main, *c), s) }
                    }).collect();
                    steps.push(page_name(m, MenuId::Main, cycle[0]));
                    let chain = steps.join(" → ");
                    if video {
                        add(Severity::Info, Rule::AutoLoop, Place::Page(MenuId::Main, cycle[0]), trf!("Endless playback without any key pressed: {} (demo loop?).", chain));
                    } else {
                        add(Severity::Warning, Rule::AutoLoop, Place::Page(MenuId::Main, cycle[0]), trf!("Loop without any key pressed: {}; the disc goes round in circles until a key is pressed.", chain));
                    }
                }
                break;
            }
            if path.len() > np { break; }
            path.push(k);
            k = q;
        }
    }

    // 5. fleches, langues, boutons en double : memes regles pour tous les menus
    let everywhere: Vec<usize> = (0..n).collect();
    check_arrows(m, &main, &mut add);
    check_languages(m, &main, &everywhere, &mut add);
    check_duplicates(m, &main, &mut add);

    // 6. chapitres
    for (k, d) in m.designs.free.iter().enumerate() {
        for (idx, it) in d.items.iter().enumerate() {
            if let crate::design::Kind::Slot { video: Some(v), chapter: Some(id), link: None, .. } = it.kind {
                if v < n && !m.videos[v].chapters.iter().any(|c| c.id == id) {
                    add(Severity::Info, Rule::Chapters, Place::Item(MenuId::Main, k, idx), trf!("{}: the linked chapter no longer exists in {}; the thumbnail keeps its time.", item_name(m, MenuId::Main, k, idx), video_name(m, v)));
                }
            }
        }
        for b in &buttons[k] {
            if let ButtonAction::PlayFrom(v, t) = b.action {
                if let Some(dur) = duration(v).filter(|d| *d > 0.0) {
                    if t >= dur {
                        add(Severity::Error, Rule::Chapters, Place::Item(MenuId::Main, k, b.item), trf!("{} starts at {}, after the end of {} ({}).", item_name(m, MenuId::Main, k, b.item), mmss(t), video_name(m, v), mmss(dur)));
                    }
                }
            }
        }
    }

    // carte du disque
    let pages = main.nodes(m, &reach);
    let videos = (0..n).map(|v| VideoNode { title: video_title(m, v), from: from[v].clone(), returns: returns[v].clone(), from_popups: popups.from[v].clone(), played: played[v] }).collect();
    out.sort_by_key(|f| f.severity);
    Report { findings: out, pages, videos, popups: popups.nodes, home, generated: false }
}

/// Fleches de la telecommande : tous les boutons joignables depuis celui qui est selectionne a l'ouverture.
fn check_arrows(m: &ProjectModel, menu: &Menu, add: Add) {
    let dirs = [tr("up"), tr("down"), tr("left"), tr("right")];
    for (k, bs) in menu.buttons.iter().enumerate() {
        if bs.len() < 2 { continue; }
        let nb = |i: usize| -> [usize; 4] { let n = bs[i].neighbors; [n.0, n.1, n.2, n.3] };
        let mut seen = vec![false; bs.len()];
        let mut todo = vec![0usize];
        seen[0] = true;
        while let Some(i) = todo.pop() {
            for j in nb(i) {
                if j < bs.len() && !seen[j] { seen[j] = true; todo.push(j); }
            }
        }
        for (i, b) in bs.iter().enumerate().filter(|(i, _)| !seen[*i]) {
            add(Severity::Warning, Rule::Arrows, Place::Item(menu.id, k, b.item), trf!("{} cannot be reached with the arrows from the button selected when the page opens ({}).", item_name(m, menu.id, k, b.item), item_name(m, menu.id, k, bs[0].item)));
            let _ = i;
        }
        // fleches choisies a la main sans retour
        for (i, b) in bs.iter().enumerate() {
            let nav = menu.pages[k].items[b.item].nav;
            for d in 0..4 {
                if !matches!(nav.get(d), crate::design::NavLink::Item(_)) { continue; }
                let j = nb(i)[d];
                if j == i || j >= bs.len() { continue; }
                let back = nb(j)[[1, 0, 3, 2][d]];
                if back != i {
                    let other = if back == j { tr("does not move").to_string() } else { trf!("→ {}", item_name(m, menu.id, k, bs[back].item)) };
                    add(Severity::Info, Rule::Arrows, Place::Item(menu.id, k, b.item), trf!("One-way arrow: {} ▸ {} → {}, but {} ▸ {} {}.",
                        item_name(m, menu.id, k, b.item), dirs[d], item_name(m, menu.id, k, bs[j].item), item_name(m, menu.id, k, bs[j].item), dirs[[1, 0, 3, 2][d]], other));
                }
            }
        }
    }
}

/// Langues : reglage audio ou sous-titres sans piste dans certaines des videos `videos` (celles ou le menu sert).
fn check_languages(m: &ProjectModel, menu: &Menu, videos: &[usize], add: Add) {
    let has_audio = |v: usize, id: u32| -> bool {
        let ve = &m.videos[v];
        if ve.audio.is_empty() { m.language(id).is_some_and(|l| l.code == m.lang) } else { ve.audio.iter().any(|t| t.lang_id == id) }
    };
    let has_subs = |v: usize, id: u32| m.videos[v].subs.iter().any(|t| t.lang_id == id);
    for (k, bs) in menu.buttons.iter().enumerate() {
        for (bi, b) in bs.iter().enumerate() {
            let played: Option<usize> = match menu.effects[k][bi].0 { Some(Dest::Video(v)) => Some(v), _ => None };
            let concerned: Vec<usize> = played.map_or_else(|| videos.to_vec(), |v| vec![v]);
            if let ButtonAction::Go(Target::Audio(id, _)) = b.action {
                if m.language(id).is_some() {
                    let missing: Vec<usize> = concerned.iter().copied().filter(|v| !has_audio(*v, id)).collect();
                    // aucune video : deja signale par la validation du projet
                    if !missing.is_empty() && (0..m.videos.len()).any(|v| has_audio(v, id)) {
                        add(Severity::Warning, Rule::Languages, Place::Item(menu.id, k, b.item), trf!("{} (audio « {} »): {} without an audio track in this language.", item_name(m, menu.id, k, b.item), m.language_name(id), videos_list(&missing)));
                    }
                }
            }
            if let SubChoice::Lang(id) = b.sub {
                if m.language(id).is_some() {
                    let missing: Vec<usize> = concerned.iter().copied().filter(|v| !has_subs(*v, id)).collect();
                    if !missing.is_empty() {
                        add(Severity::Warning, Rule::Languages, Place::Item(menu.id, k, b.item), trf!("{} (subtitles « {} »): {} without subtitles in this language.", item_name(m, menu.id, k, b.item), m.language_name(id), videos_list(&missing)));
                    }
                }
            }
        }
    }
}

/// Boutons qui font exactement la meme chose sur une page.
fn check_duplicates(m: &ProjectModel, menu: &Menu, add: Add) {
    for (k, bs) in menu.buttons.iter().enumerate() {
        let key = |bi: usize| -> String {
            let b = &bs[bi];
            let (d, r) = menu.effects[k][bi];
            let act = match b.action {
                ButtonAction::PlayFrom(v, t) => format!("v{v}@{t:.2}|{r:?}"),
                ButtonAction::Go(Target::Stay(e)) => format!("s{e:?}"),
                ButtonAction::Go(Target::Audio(id, e)) => format!("a{id}|{e:?}"),
                _ => format!("{d:?}|{r:?}"),
            };
            format!("{act}|{:?}", b.sub)
        };
        let keys: Vec<String> = (0..bs.len()).map(key).collect();
        let mut done = vec![false; bs.len()];
        for i in 0..bs.len() {
            if done[i] || menu.effects[k][i].0.is_none() && !matches!(bs[i].action, ButtonAction::Go(Target::Stay(_) | Target::Audio(..))) { continue; }
            let same: Vec<usize> = (i + 1..bs.len()).filter(|j| keys[*j] == keys[i]).collect();
            if same.is_empty() { continue; }
            for j in &same { done[*j] = true; }
            let mut names: Vec<String> = std::iter::once(i).chain(same).map(|j| item_name(m, menu.id, k, bs[j].item)).collect();
            let last = names.pop().unwrap_or_default();
            add(Severity::Info, Rule::Duplicates, Place::Item(menu.id, k, bs[i].item), trf!("{} and {} do exactly the same thing.", names.join(", "), last));
        }
    }
}

// ------------------------------------------------------------------ menus pop-up
/// Ce que l'analyse des pop-up apprend au reste : videos lancees seules (pop-up compris), « Tout lire » lance depuis un pop-up, videos
/// dont le pop-up lance chaque video, et la carte.
struct Popups { alone: Vec<bool>, play_all: bool, from: Vec<Vec<usize>>, nodes: Vec<PopupNode> }

/// Nombre de chapitres d'une video sur le disque ; `None` s'il depend d'une duree encore inconnue.
fn chapter_count(m: &ProjectModel, v: usize, duration: Option<f64>) -> Option<usize> {
    let ve = &m.videos[v];
    if ve.chapters.is_empty() && ve.auto_s.is_some() && duration.is_none() { return None; }
    Some(ve.chapter_list(duration).len())
}

/// Controle les menus pop-up utilises. `alone` : videos lancees seules par le menu principal depuis une page accessible ; leurs
/// pop-up peuvent en lancer d'autres (« Tout lire » joue les videos sans pop-up).
fn check_popups(m: &ProjectModel, duration: &dyn Fn(usize) -> Option<f64>, home: usize, mut alone: Vec<bool>, add: Add) -> Popups {
    let n = m.videos.len();
    let counts: Vec<Option<usize>> = (0..n).map(|v| chapter_count(m, v, duration(v))).collect();
    struct Used<'a> { popup: &'a Popup, menu: Menu<'a>, videos: Vec<usize>, reach: Vec<bool> }
    let used: Vec<Used> = m.designs.popups_in_use(n).into_iter().map(|(owner, popup)| {
        let id = owner.map_or(MenuId::Popup, MenuId::PopupOf);
        // modele commun : toutes ses vignettes, chaque video gardant celles de ses chapitres
        let menu = Menu::new(m, id, &popup.pages, home, owner.and_then(|v| counts[v]));
        let videos = owner.map_or_else(|| (0..n).filter(|v| !m.designs.popup_custom.contains_key(v) && popup.covers(*v)).collect(), |v| vec![v]);
        let reach = menu.reachable(0);
        Used { popup, menu, videos, reach }
    }).collect();

    // videos lancees de pop-up en pop-up
    let mut from: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut play_all = false;
    let launches = |u: &Used, only_reachable: bool| -> Vec<Dest> {
        u.menu.effects.iter().zip(&u.reach).filter(|(_, r)| **r || !only_reachable).flat_map(|(e, _)| e.iter().filter_map(|x| x.0)).collect()
    };
    for u in &used {
        for d in launches(u, false) {
            if let Dest::Video(w) = d { for v in &u.videos { if !from[w].contains(v) { from[w].push(*v); } } }
        }
    }
    let mut todo: Vec<usize> = (0..n).filter(|v| alone[*v]).collect();
    while let Some(v) = todo.pop() {
        let Some(u) = used.iter().find(|u| u.videos.contains(&v)) else { continue };
        for d in launches(u, true) {
            match d {
                Dest::Video(w) if !alone[w] => { alone[w] = true; todo.push(w); }
                Dest::PlayAll => play_all = true,
                _ => {}
            }
        }
    }

    for u in &used {
        let (id, name) = (u.menu.id, |k: usize| page_name(m, u.menu.id, k));
        // jamais ouvert : ses videos ne passent que par « Tout lire » (une video jamais lancee est signalee a part)
        if !u.videos.iter().any(|v| alone[*v]) {
            add(Severity::Warning, Rule::Reach, Place::Page(id, 0), trf!("« {} »: this pop-up menu can never open: no button plays {} on its own (“Play all” has no pop-up menu).", name(0), videos_list(&u.videos)));
        }
        for q in (0..u.reach.len()).filter(|q| !u.reach[*q]) {
            add(Severity::Warning, Rule::Reach, Place::Page(id, q), trf!("Page « {} » cannot be reached: no button leads to it from the first page of the pop-up menu.", name(q)));
        }
        for (k, page) in u.popup.pages.iter().enumerate() {
            // vignettes d'un chapitre qu'aucune des videos n'a : absentes du disque. S'il ne manque que dans certaines videos,
            // c'est le fonctionnement voulu du modele commun.
            for (i, it) in page.items.iter().enumerate() {
                let crate::design::Kind::Slot { chapter: Some(r), .. } = it.kind else { continue };
                if u.videos.iter().all(|v| counts[*v].is_some_and(|c| r == 0 || r as usize > c)) {
                    add(Severity::Warning, Rule::Chapters, Place::Item(id, k, i), trf!("{}: no chapter {} in {}; the thumbnail will not be on the disc.", item_name(m, id, k, i), r, videos_list(&u.videos)));
                }
            }
            // une page sans aucun bouton arrete la generation
            let empty: Vec<usize> = u.videos.iter().copied().filter(|v| Menu::new(m, id, &u.popup.pages, home, counts[*v].or(Some(usize::MAX))).buttons[k].is_empty()).collect();
            if !empty.is_empty() {
                add(Severity::Error, Rule::Reach, Place::Page(id, k), trf!("Page « {} » has no button for {}: the disc cannot be built. Add a button that is always there, such as “Close”.", name(k), videos_list(&empty)));
            }
        }
        check_arrows(m, &u.menu, add);
        check_languages(m, &u.menu, &u.videos, add);
        check_duplicates(m, &u.menu, add);
    }
    let nodes = used.iter().map(|u| PopupNode { menu: u.menu.id, videos: u.videos.clone(), pages: u.menu.nodes(m, &u.reach) }).collect();
    Popups { alone, play_all, from, nodes }
}
