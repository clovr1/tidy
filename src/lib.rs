//! Tidy core: decides what goes where, moves files, and can take it all back.
//!
//! Rules that never change:
//! * nothing is deleted;
//! * nothing is overwritten (a clash gets " (2)" in the name);
//! * only files lying directly in the chosen folder are touched, never sub-folders;
//! * every move is written to an undo log, so the last tidy can be reversed.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod update;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Id,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Id => "id",
        }
    }
    pub fn from_code(s: &str) -> Option<Lang> {
        match s.trim().to_ascii_lowercase().as_str() {
            "en" => Some(Lang::En),
            "id" => Some(Lang::Id),
            _ => None,
        }
    }
}

/// Indonesian names for the folders Tidy makes (the table above is English).
const NAMES_ID: &[(&str, &str)] = &[
    ("Images", "Gambar"),
    ("Photos", "Foto"),
    ("Graphics", "Grafis"),
    ("Screenshots", "Tangkapan Layar"),
    ("Videos", "Video"),
    ("Music", "Musik"),
    ("Documents", "Dokumen"),
    ("Presentations", "Presentasi"),
    ("Text", "Teks"),
    ("Archives", "Arsip"),
    ("Programs", "Program"),
    ("Installers", "Installer"),
    ("Code", "Kode"),
    ("Other", "Lainnya"),
    ("Folders", "Folder"),
    ("Projects", "Proyek"),
];

fn local_name(en: &str, lang: Lang) -> String {
    match lang {
        Lang::En => en.to_string(),
        Lang::Id => NAMES_ID.iter().find(|(e, _)| *e == en).map(|(_, i)| i.to_string()).unwrap_or_else(|| en.to_string()),
    }
}

/// The folder name to use under `parent`. If the other language's name already exists there
/// (from an earlier tidy), that one is reused, so switching language never makes a second set.
fn seg_name(parent: &Path, en: &str, lang: Lang) -> String {
    let wanted = local_name(en, lang);
    let other = local_name(en, if lang == Lang::En { Lang::Id } else { Lang::En });
    if wanted != other && !parent.join(&wanted).exists() && parent.join(&other).exists() {
        return other;
    }
    wanted
}

/// What went wrong, so the app can say it in the chosen language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    NotFound,
    DriveRoot,
    UserFolder,
    SystemFolder,
    CannotOpen(String),
    NothingToUndo,
    Other(String),
}

impl Problem {
    pub fn text(&self, lang: Lang) -> String {
        let (en, id): (String, String) = match self {
            Problem::NotFound => ("Folder not found.".into(), "Folder tidak ditemukan.".into()),
            Problem::DriveRoot => (
                "The top of a drive (such as C:\\) cannot be tidied.".into(),
                "Folder utama drive (seperti C:\\) tidak boleh dirapikan.".into(),
            ),
            Problem::UserFolder => (
                "Pick a folder inside your user folder (for example Downloads), not the user folder itself.".into(),
                "Pilih folder di dalam folder pengguna (mis. Downloads), bukan folder penggunanya.".into(),
            ),
            Problem::SystemFolder => ("System folders cannot be tidied.".into(), "Folder sistem tidak boleh dirapikan.".into()),
            Problem::CannotOpen(e) => (format!("Cannot open the folder: {e}"), format!("Tidak bisa membuka folder: {e}")),
            Problem::NothingToUndo => ("Nothing to undo.".into(), "Tidak ada yang bisa diurungkan.".into()),
            Problem::Other(e) => (e.clone(), e.clone()),
        };
        if lang == Lang::Id { id } else { en }
    }
}

/// Why one item was not moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    InUse,
    Gone,
    Other(String),
}

impl Reason {
    pub fn text(&self, lang: Lang) -> String {
        match (self, lang) {
            (Reason::InUse, Lang::En) => "in use by another program, or no permission".into(),
            (Reason::InUse, Lang::Id) => "sedang dipakai program lain atau tidak ada izin".into(),
            (Reason::Gone, Lang::En) => "it is no longer there".into(),
            (Reason::Gone, Lang::Id) => "sudah tidak ada".into(),
            (Reason::Other(e), _) => e.clone(),
        }
    }
}

/// The saved choice, else the Windows display language, else English.
pub fn load_lang() -> Lang {
    fs::read_to_string(lang_file()).ok().and_then(|s| Lang::from_code(&s)).unwrap_or_else(system_lang)
}

pub fn save_lang(lang: Lang) {
    let f = lang_file();
    if let Some(p) = f.parent() {
        let _ = fs::create_dir_all(p);
    }
    let _ = fs::write(f, lang.code());
}

fn lang_file() -> PathBuf {
    default_log().with_file_name("lang")
}

#[cfg(windows)]
fn system_lang() -> Lang {
    extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
    }
    let mut buf = [0u16; 86];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    let name = String::from_utf16_lossy(&buf[..(n.max(1) as usize - 1)]);
    if name.to_ascii_lowercase().starts_with("id") { Lang::Id } else { Lang::En }
}
#[cfg(not(windows))]
fn system_lang() -> Lang {
    let l = std::env::var("LANG").unwrap_or_default().to_ascii_lowercase();
    if l.starts_with("id") { Lang::Id } else { Lang::En }
}

/// Where each kind of file goes: (folder, sub-folder or "", extensions).
/// With "split into kinds" off, the sub-folder is ignored.
pub const KINDS: &[(&str, &str, &[&str])] = &[
    ("Images", "Photos", &["jpg", "jpeg", "heic", "tif", "tiff", "avif", "raw", "cr2", "nef", "dng"]),
    ("Images", "Graphics", &["png", "gif", "webp", "bmp", "svg", "psd", "ai", "ico", "eps"]),
    ("Videos", "", &["mp4", "mkv", "avi", "mov", "wmv", "flv", "webm", "m4v", "mpeg", "mpg", "3gp"]),
    ("Music", "", &["mp3", "wav", "flac", "aac", "ogg", "m4a", "wma", "opus", "mid", "midi"]),
    ("Documents", "PDF", &["pdf"]),
    ("Documents", "Word", &["doc", "docx", "odt", "rtf"]),
    ("Documents", "Spreadsheets", &["xls", "xlsx", "ods", "csv"]),
    ("Documents", "Presentations", &["ppt", "pptx", "odp"]),
    ("Documents", "Text", &["txt", "md"]),
    ("Documents", "Ebooks", &["epub"]),
    ("Archives", "", &["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"]),
    ("Programs", "Installers", &["exe", "msi", "msix", "appx"]),
    ("Programs", "Android", &["apk"]),
    (
        "Code",
        "",
        &[
            "py", "js", "ts", "rs", "go", "java", "c", "cpp", "h", "cs", "html", "css", "json", "xml", "yml", "yaml", "sh",
            "ps1", "bat", "sql", "ipynb",
        ],
    ),
];

/// Folder for files whose type is not in the table (only used when the option is on).
pub const OTHER: &str = "Other";
/// Folder that collects loose folders (only when that option is on).
pub const FOLDERS: &str = "Folders";
const SCREENSHOTS: &str = "Screenshots";

/// Half-downloaded files and shortcuts: never touched.
const SKIP_EXT: &[&str] = &["crdownload", "part", "tmp", "download", "partial", "opdownload", "lnk", "url", "ini"];

/// The top-level folders Tidy makes; they are never moved or grouped themselves.
fn own_folder(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == OTHER.to_ascii_lowercase()
        || n == FOLDERS.to_ascii_lowercase()
        || KINDS.iter().any(|(c, _, _)| c.to_ascii_lowercase() == n)
        || NAMES_ID.iter().any(|(_, i)| i.to_ascii_lowercase() == n)
}

/// Top-level folder for an extension.
pub fn category(ext: &str) -> Option<&'static str> {
    kind(ext).map(|(c, _)| c)
}

/// (folder, sub-folder) for an extension.
pub fn kind(ext: &str) -> Option<(&'static str, &'static str)> {
    let e = ext.to_ascii_lowercase();
    KINDS.iter().find(|(_, _, list)| list.contains(&e.as_str())).map(|(c, s, _)| (*c, *s))
}

#[derive(Clone, Debug)]
pub struct Options {
    /// Images/2026-12 inside the final folder.
    pub by_month: bool,
    /// Unknown types go to "Other" instead of staying where they are.
    pub other_folder: bool,
    /// Files changed more recently than this are left alone (they may still be downloading).
    pub min_age: Duration,
    /// Documents/PDF, Documents/Word, Images/Screenshots ... instead of one folder per type.
    pub subtypes: bool,
    /// Files (and folders) with a similar name go into one folder, e.g. Documents/PDF/Invoice.
    pub group_names: bool,
    /// A name group needs at least this many members.
    pub group_min: usize,
    /// Also gather loose folders under "Folders" by name or by what they contain.
    pub folders: bool,
    /// Language of the folder names Tidy makes.
    pub lang: Lang,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            by_month: false,
            other_folder: false,
            min_age: Duration::from_secs(10 * 60),
            subtypes: true,
            group_names: true,
            group_min: 3,
            folders: false,
            lang: Lang::En,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
    /// The folder it joins, relative to the chosen folder, without the month: "Documents/PDF/Invoice".
    pub group: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Skipped {
    /// Changed a moment ago.
    pub too_new: usize,
    /// Half-downloaded files, shortcuts, desktop.ini.
    pub partial: usize,
    /// Hidden or system files.
    pub hidden: usize,
    /// Type not in the table and "Other" is off.
    pub unknown: usize,
    /// Folders left where they are (only counted when the folders option is on).
    pub folders: usize,
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub root: PathBuf,
    pub moves: Vec<Move>,
    pub skipped: Skipped,
}

impl Plan {
    /// (destination folder, number of items), sorted by name.
    pub fn summary(&self) -> Vec<(String, usize)> {
        let mut map: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for m in &self.moves {
            *map.entry(m.group.as_str()).or_default() += 1;
        }
        map.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }
}

/// Refuses folders that must never be reorganised: drive roots, Windows, Program Files, the user profile itself.
pub fn check_root(path: &Path, home: Option<&Path>) -> Result<(), Problem> {
    if !path.is_dir() {
        return Err(Problem::NotFound);
    }
    if path.file_name().is_none() {
        return Err(Problem::DriveRoot);
    }
    if let Some(h) = home {
        if path == h {
            return Err(Problem::UserFolder);
        }
    }
    let bad = ["windows", "program files", "program files (x86)", "programdata", "system32"];
    for c in path.components() {
        let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        if bad.contains(&s.as_str()) {
            return Err(Problem::SystemFolder);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_hidden(meta: &fs::Metadata, _name: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & (0x2 | 0x4) != 0
}
#[cfg(not(windows))]
fn is_hidden(_meta: &fs::Metadata, name: &str) -> bool {
    name.starts_with('.')
}

/// Year and month of a unix time (UTC).
pub fn year_month(secs: i64) -> (i64, u32) {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m as u32)
}

/// `name.ext` -> `name (2).ext`, `name (3).ext`, ... until it names nothing that exists or is already planned.
fn free_name(dir: &Path, file: &str, taken: &HashSet<PathBuf>, is_dir: bool) -> PathBuf {
    let first = dir.join(file);
    if !first.exists() && !taken.contains(&first) {
        return first;
    }
    let (stem, ext) = match file.rfind('.') {
        Some(i) if i > 0 && !is_dir => (&file[..i], &file[i..]),
        _ => (file, ""),
    };
    let mut n = 2;
    loop {
        let p = dir.join(format!("{stem} ({n}){ext}"));
        if !p.exists() && !taken.contains(&p) {
            return p;
        }
        n += 1;
    }
}

// ---------------------------------------------------------------------------------------------
// Names: which files "belong together"

const SEPS: &[char] = &[' ', '_', '-', '.', '(', ')', '[', ']', ','];
const TAIL_WORDS: &[&str] = &["v", "ver", "version", "copy", "final", "rev", "draft", "no", "nr"];
const GENERIC: &[&str] = &["new", "copy", "untitled", "final", "file", "files", "document", "download", "from", "with", "this", "that", "your"];

/// Strips a trailing "v", "copy", "final" ... that belongs to the number after it ("Report v2" -> "Report").
fn strip_tail_words(mut s: &str) -> &str {
    loop {
        s = s.trim_end_matches(SEPS);
        let lower = s.to_ascii_lowercase();
        let mut cut = None;
        for w in TAIL_WORDS {
            if lower.ends_with(w) {
                let before = &s[..s.len() - w.len()];
                if before.is_empty() || before.ends_with(SEPS) {
                    cut = Some(before);
                    break;
                }
            }
        }
        match cut {
            Some(b) if !b.trim_matches(SEPS).is_empty() => s = b,
            _ => return s,
        }
    }
}

/// Name before the first digit: "IMG_0042" -> "IMG", "Invoice 2026-01" -> "Invoice". Needs a digit and 3+ letters.
fn key_before_digits(stem: &str) -> Option<&str> {
    let i = stem.find(|c: char| c.is_ascii_digit())?;
    let k = strip_tail_words(stem[..i].trim_start_matches(SEPS));
    (k.chars().filter(|c| c.is_alphabetic()).count() >= 3).then_some(k)
}

/// First word: "holiday bali photos" -> "holiday". Needs 4+ letters and must not be a filler word.
fn key_first_word(stem: &str) -> Option<&str> {
    let s = stem.trim_start_matches(SEPS);
    let end = s.find(|c: char| SEPS.contains(&c) || c.is_ascii_digit()).unwrap_or(s.len());
    let w = &s[..end];
    (w.chars().count() >= 4 && w.chars().all(|c| c.is_alphabetic()) && !GENERIC.contains(&w.to_ascii_lowercase().as_str())).then_some(w)
}

/// A name that is safe as a Windows folder name, or None.
fn folder_name(k: &str) -> Option<String> {
    let s: String = k.chars().filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control()).collect();
    let s = s.trim_matches(|c: char| c == ' ' || c == '.').to_string();
    let reserved = ["con", "prn", "aux", "nul", "com1", "com2", "com3", "lpt1", "lpt2", "lpt3"];
    (!s.is_empty() && !reserved.contains(&s.to_ascii_lowercase().as_str()) && s.len() <= 60).then_some(s)
}

struct Item {
    from: PathBuf,
    name: String,
    /// "Documents/PDF"
    base: Vec<String>,
    stem: String,
    modified: SystemTime,
    is_dir: bool,
    key: Option<String>,
}

/// Gives every item a `key` when at least `min` items in the same destination share a name.
fn assign_name_groups(items: &mut [Item], min: usize) {
    let mut bases: Vec<Vec<String>> = items.iter().map(|i| i.base.clone()).collect();
    bases.sort();
    bases.dedup();
    for base in bases {
        let idx: Vec<usize> = (0..items.len()).filter(|&i| items[i].base == base).collect();
        for pass in 0..2 {
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            for &i in &idx {
                if items[i].key.is_some() {
                    continue;
                }
                let stem = items[i].stem.clone();
                let k = if pass == 0 { key_before_digits(&stem) } else { key_first_word(&stem) };
                let Some(k) = k else { continue };
                let lower = k.to_ascii_lowercase();
                match groups.iter_mut().find(|(g, _)| *g == lower) {
                    Some((_, v)) => v.push(i),
                    None => groups.push((lower, vec![i])),
                }
            }
            for (_, members) in groups {
                if members.len() < min {
                    continue;
                }
                let first = members.iter().min_by_key(|&&i| items[i].name.to_lowercase()).copied().unwrap();
                let stem = items[first].stem.clone();
                let k = if pass == 0 { key_before_digits(&stem) } else { key_first_word(&stem) };
                let Some(label) = k.and_then(folder_name) else { continue };
                // "Screenshots/Screenshots" would be silly
                if base.last().is_some_and(|l| l.trim_end_matches('s').eq_ignore_ascii_case(label.trim_end_matches('s'))) {
                    continue;
                }
                for i in members {
                    items[i].key = Some(label.clone());
                }
            }
        }
    }
}

fn is_screenshot(stem: &str) -> bool {
    let s = stem.to_ascii_lowercase();
    ["screenshot", "screen shot", "screen_shot", "screen-shot", "snip", "capture d", "tangkapan layar"].iter().any(|p| s.starts_with(p))
}

const PROJECT_MARKERS: &[&str] = &[
    ".git", "package.json", "cargo.toml", "pom.xml", "requirements.txt", "go.mod", "build.gradle", "pyproject.toml", "composer.json", "makefile",
];

/// What a folder mostly holds: "Projects" for code projects, otherwise the folder of its most common file type.
fn folder_kind(dir: &Path) -> Option<String> {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if PROJECT_MARKERS.contains(&n.as_str()) || n.ends_with(".sln") || n.ends_with(".csproj") {
                return Some("Projects".into());
            }
        }
    }
    let mut counts: std::collections::BTreeMap<&'static str, usize> = Default::default();
    let mut seen = 0usize;
    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            seen += 1;
            if seen > 400 {
                break;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() && depth < 3 {
                stack.push((e.path(), depth + 1));
            } else if ft.is_file() {
                let name = e.file_name().to_string_lossy().to_string();
                if let Some(ext) = Path::new(&name).extension() {
                    if let Some(c) = category(&ext.to_string_lossy()) {
                        *counts.entry(c).or_default() += 1;
                    }
                }
            }
        }
    }
    let total: usize = counts.values().sum();
    let (best, n) = counts.into_iter().max_by_key(|(_, n)| *n)?;
    (total > 0 && n * 10 >= total * 6).then(|| if best == "Code" { "Projects".to_string() } else { best.to_string() })
}

/// Looks at the folder and says what would move where. Changes nothing.
pub fn plan(root: &Path, opts: &Options, now: SystemTime) -> Result<Plan, Problem> {
    let rd = fs::read_dir(root).map_err(|e| Problem::CannotOpen(e.to_string()))?;
    let mut skipped = Skipped::default();
    let mut items: Vec<Item> = Vec::new();
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        let fresh = now.duration_since(modified).unwrap_or_default() < opts.min_age;
        if meta.is_dir() {
            // Loose folders are only touched when asked, and never our own or hidden ones.
            if !opts.folders {
                continue;
            }
            if own_folder(&name) || is_hidden(&meta, &name) || name.starts_with('$') || name.starts_with('.') {
                continue;
            }
            if fresh {
                skipped.too_new += 1;
                continue;
            }
            items.push(Item {
                from: entry.path(),
                stem: name.clone(),
                name,
                base: vec![FOLDERS.to_string()], // refined below once the kind is known
                modified,
                is_dir: true,
                key: None,
            });
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        if is_hidden(&meta, &name) {
            skipped.hidden += 1;
            continue;
        }
        let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if SKIP_EXT.contains(&ext.as_str()) {
            skipped.partial += 1;
            continue;
        }
        if fresh {
            skipped.too_new += 1;
            continue;
        }
        let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| name.clone());
        let base: Vec<String> = match kind(&ext) {
            Some((c, s)) => {
                let mut b = vec![c.to_string()];
                if opts.subtypes {
                    if c == "Images" && is_screenshot(&stem) {
                        b.push(SCREENSHOTS.to_string());
                    } else if !s.is_empty() {
                        b.push(s.to_string());
                    }
                }
                b
            }
            None if opts.other_folder => vec![OTHER.to_string()],
            None => {
                skipped.unknown += 1;
                continue;
            }
        };
        items.push(Item { from: entry.path(), name, base, stem, modified, is_dir: false, key: None });
    }

    // Similar names first (files with files, folders with folders: they have different bases).
    if opts.group_names {
        assign_name_groups(&mut items, opts.group_min.max(2));
    }
    // A loose folder that no name group claimed goes by what it holds; if that is unclear it stays.
    let mut kept_folders = Vec::new();
    for it in items.iter_mut().filter(|i| i.is_dir && i.key.is_none()) {
        match folder_kind(&it.from) {
            Some(k) => it.base = vec![FOLDERS.to_string(), k],
            None => kept_folders.push(it.from.clone()),
        }
    }
    skipped.folders = kept_folders.len();
    items.retain(|i| !kept_folders.contains(&i.from));

    items.sort_by(|a, b| (&a.base, a.name.to_lowercase()).cmp(&(&b.base, b.name.to_lowercase())));
    let mut taken: HashSet<PathBuf> = HashSet::new();
    let mut moves = Vec::new();
    for it in items {
        let mut rel: Vec<String> = Vec::new();
        let mut dir = root.to_path_buf();
        for seg in it.base.iter().filter(|s| !s.is_empty()) {
            let name = seg_name(&dir, seg, opts.lang);
            dir = dir.join(&name);
            rel.push(name);
        }
        if let Some(k) = &it.key {
            // "Screenshots/Screenshot" would be silly in any language
            let same = rel.last().is_some_and(|l| l.trim_end_matches('s').eq_ignore_ascii_case(k.trim_end_matches('s')));
            if !same {
                dir = dir.join(k);
                rel.push(k.clone());
            }
        }
        let group = rel.join("/");
        if opts.by_month && !it.is_dir {
            let secs = it.modified.duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            let (y, m) = year_month(secs);
            dir = dir.join(format!("{y}-{m:02}"));
        }
        let to = free_name(&dir, &it.name, &taken, it.is_dir);
        taken.insert(to.clone());
        moves.push(Move { from: it.from, to, group, is_dir: it.is_dir });
    }
    Ok(Plan { root: root.to_path_buf(), moves, skipped })
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub done: Vec<(PathBuf, PathBuf)>,
    pub failed: Vec<(PathBuf, Reason)>,
}

fn explain(e: &std::io::Error) -> Reason {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => Reason::InUse,
        std::io::ErrorKind::NotFound => Reason::Gone,
        _ => Reason::Other(e.to_string()),
    }
}

/// Moves the files. A file that is in use or has vanished is reported and skipped; the rest carry on.
pub fn apply(plan: &Plan) -> Report {
    let mut rep = Report::default();
    let mut taken: HashSet<PathBuf> = HashSet::new();
    for m in &plan.moves {
        if !m.from.exists() {
            rep.failed.push((m.from.clone(), Reason::Gone));
            continue;
        }
        let dir = m.to.parent().unwrap_or(&plan.root).to_path_buf();
        if let Err(e) = fs::create_dir_all(&dir) {
            rep.failed.push((m.from.clone(), explain(&e)));
            continue;
        }
        // Something may have appeared since the preview: look again, never overwrite.
        let file = m.to.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let to = free_name(&dir, &file, &taken, m.is_dir);
        taken.insert(to.clone());
        match fs::rename(&m.from, &to) {
            Ok(()) => rep.done.push((m.from.clone(), to)),
            Err(e) => rep.failed.push((m.from.clone(), explain(&e))),
        }
    }
    rep
}

// ---------------------------------------------------------------------------------------------
// Undo

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub when: u64,
    pub root: PathBuf,
    pub moves: Vec<(PathBuf, PathBuf)>,
}

const KEEP_RUNS: usize = 20;

pub fn load_runs(log: &Path) -> Vec<Run> {
    fs::read_to_string(log).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_runs(log: &Path, runs: &[Run]) -> Result<(), String> {
    if let Some(p) = log.parent() {
        fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string(runs).map_err(|e| e.to_string())?;
    fs::write(log, text).map_err(|e| e.to_string())
}

/// Remember a finished tidy so it can be undone.
pub fn record(log: &Path, root: &Path, done: &[(PathBuf, PathBuf)], now: SystemTime) -> Result<(), String> {
    if done.is_empty() {
        return Ok(());
    }
    let mut runs = load_runs(log);
    let when = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    runs.push(Run { when, root: root.to_path_buf(), moves: done.to_vec() });
    if runs.len() > KEEP_RUNS {
        runs.drain(..runs.len() - KEEP_RUNS);
    }
    save_runs(log, &runs)
}

#[derive(Clone, Debug, Default)]
pub struct UndoReport {
    pub restored: usize,
    /// The moved file is gone (renamed, moved on, or deleted by you).
    pub missing: usize,
    pub failed: usize,
    pub root: Option<PathBuf>,
}

/// Puts the files of the most recent tidy back where they were. Empty folders that tidy made are removed.
pub fn undo_last(log: &Path) -> Result<UndoReport, Problem> {
    let mut runs = load_runs(log);
    let Some(run) = runs.pop() else {
        return Err(Problem::NothingToUndo);
    };
    let mut rep = UndoReport { root: Some(run.root.clone()), ..Default::default() };
    let taken = HashSet::new();
    for (from, to) in run.moves.iter().rev() {
        if !to.exists() {
            rep.missing += 1;
            continue;
        }
        let dir = from.parent().unwrap_or(&run.root);
        let file = from.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let back = free_name(dir, &file, &taken, to.is_dir()); // never overwrite what is there now
        match fs::rename(to, &back) {
            Ok(()) => rep.restored += 1,
            Err(_) => rep.failed += 1,
        }
        // remove the category / month folders if they are now empty (fails harmlessly when not empty)
        let mut d = to.parent();
        while let Some(p) = d {
            if p == run.root || !p.starts_with(&run.root) {
                break;
            }
            if fs::remove_dir(p).is_err() {
                break;
            }
            d = p.parent();
        }
    }
    save_runs(log, &runs).map_err(Problem::Other)?;
    Ok(rep)
}

pub fn has_undo(log: &Path) -> bool {
    !load_runs(log).is_empty()
}

/// Where the undo log lives: `%APPDATA%\Tidy\undo.json`.
pub fn default_log() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("Tidy").join("undo.json")
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// Downloads / Desktop / Documents of the current user.
pub fn user_folder(name: &str) -> Option<PathBuf> {
    home_dir().map(|h| h.join(name)).filter(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    fn tmp(tag: &str) -> PathBuf {
        let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("tidy-test-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn make(dir: &Path, name: &str, age_secs: u64) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, name.as_bytes()).unwrap();
        let t = SystemTime::now() - Duration::from_secs(age_secs);
        File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        p
    }

    const OLD: u64 = 3600 * 24;

    /// One folder per type, no name groups: the simple mode.
    fn flat() -> Options {
        Options { subtypes: false, group_names: false, ..Options::default() }
    }

    fn rel(p: &Plan, file: &str) -> String {
        let m = p.moves.iter().find(|m| m.from.file_name().unwrap().to_string_lossy() == file).unwrap_or_else(|| panic!("{file} not planned"));
        m.to.strip_prefix(&p.root).unwrap().to_string_lossy().replace('\\', "/")
    }

    fn mkdir(d: &Path, name: &str, files: &[&str]) -> PathBuf {
        let p = d.join(name);
        fs::create_dir_all(&p).unwrap();
        for f in files {
            make(&p, f, OLD);
        }
        let t = SystemTime::now() - Duration::from_secs(OLD);
        File::open(&p).unwrap().set_modified(t).unwrap();
        p
    }

    #[test]
    fn kinds_split_documents_and_images() {
        let d = tmp("kinds");
        for f in ["a.pdf", "b.docx", "c.xlsx", "d.pptx", "e.txt", "f.jpg", "g.png", "Screenshot 2026-01-01 at 10.00.png", "h.exe", "i.apk", "j.mp3"] {
            make(&d, f, OLD);
        }
        let p = plan(&d, &Options { group_names: false, ..Options::default() }, SystemTime::now()).unwrap();
        for (f, want) in [
            ("a.pdf", "Documents/PDF/a.pdf"),
            ("b.docx", "Documents/Word/b.docx"),
            ("c.xlsx", "Documents/Spreadsheets/c.xlsx"),
            ("d.pptx", "Documents/Presentations/d.pptx"),
            ("e.txt", "Documents/Text/e.txt"),
            ("f.jpg", "Images/Photos/f.jpg"),
            ("g.png", "Images/Graphics/g.png"),
            ("Screenshot 2026-01-01 at 10.00.png", "Images/Screenshots/Screenshot 2026-01-01 at 10.00.png"),
            ("h.exe", "Programs/Installers/h.exe"),
            ("i.apk", "Programs/Android/i.apk"),
            ("j.mp3", "Music/j.mp3"),
        ] {
            assert_eq!(rel(&p, f), want);
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn similar_names_get_their_own_folder() {
        let d = tmp("names");
        for f in ["Invoice 2026-01.pdf", "Invoice 2026-02.pdf", "invoice_2026-03.pdf", "Receipt 1.pdf", "Receipt 2.pdf", "IMG_0001.jpg", "IMG_0002.jpg", "IMG_0003.jpg", "lonely.pdf"] {
            make(&d, f, OLD);
        }
        let p = plan(&d, &Options::default(), SystemTime::now()).unwrap();
        // case does not matter, the first name sorted gives the folder its spelling
        assert_eq!(rel(&p, "Invoice 2026-01.pdf"), "Documents/PDF/Invoice/Invoice 2026-01.pdf");
        assert_eq!(rel(&p, "invoice_2026-03.pdf"), "Documents/PDF/Invoice/invoice_2026-03.pdf");
        assert_eq!(rel(&p, "IMG_0002.jpg"), "Images/Photos/IMG/IMG_0002.jpg");
        // only two receipts: below the minimum of three, so no folder of their own
        assert_eq!(rel(&p, "Receipt 1.pdf"), "Documents/PDF/Receipt 1.pdf");
        assert_eq!(rel(&p, "lonely.pdf"), "Documents/PDF/lonely.pdf");
        // a lower minimum groups the receipts too
        let p2 = plan(&d, &Options { group_min: 2, ..Options::default() }, SystemTime::now()).unwrap();
        assert_eq!(rel(&p2, "Receipt 1.pdf"), "Documents/PDF/Receipt/Receipt 1.pdf");
        // and switching it off keeps everything flat per kind
        let p3 = plan(&d, &Options { group_names: false, ..Options::default() }, SystemTime::now()).unwrap();
        assert_eq!(rel(&p3, "IMG_0002.jpg"), "Images/Photos/IMG_0002.jpg");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn first_word_groups_names_without_numbers() {
        let d = tmp("words");
        for f in ["holiday bali.jpg", "holiday lombok.jpg", "holiday-java.jpg", "random.jpg", "new a.jpg", "new b.jpg", "new c.jpg"] {
            make(&d, f, OLD);
        }
        let p = plan(&d, &Options::default(), SystemTime::now()).unwrap();
        assert_eq!(rel(&p, "holiday bali.jpg"), "Images/Photos/holiday/holiday bali.jpg");
        assert_eq!(rel(&p, "holiday-java.jpg"), "Images/Photos/holiday/holiday-java.jpg");
        assert_eq!(rel(&p, "random.jpg"), "Images/Photos/random.jpg");
        // filler words such as "new" never make a folder
        assert_eq!(rel(&p, "new a.jpg"), "Images/Photos/new a.jpg");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn version_words_do_not_split_a_group() {
        assert_eq!(key_before_digits("Report v2"), Some("Report"));
        assert_eq!(key_before_digits("Report final 3"), Some("Report"));
        assert_eq!(key_before_digits("Report_copy (2)"), Some("Report_copy").map(|_| "Report"));
        assert_eq!(key_before_digits("a1"), None);
        assert_eq!(key_before_digits("plain"), None);
        assert_eq!(key_first_word("holiday bali"), Some("holiday"));
        assert_eq!(key_first_word("ab cd"), None);
        assert_eq!(key_first_word("new thing"), None);
        assert_eq!(folder_name("CON"), None);
        assert_eq!(folder_name("a:b?c"), Some("abc".to_string()));
    }

    #[test]
    fn screenshots_do_not_nest_in_a_folder_of_the_same_name() {
        let d = tmp("shots");
        for f in ["Screenshot 1.png", "Screenshot 2.png", "Screenshot 3.png"] {
            make(&d, f, OLD);
        }
        let p = plan(&d, &Options::default(), SystemTime::now()).unwrap();
        assert_eq!(rel(&p, "Screenshot 2.png"), "Images/Screenshots/Screenshot 2.png");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn folders_stay_put_unless_asked() {
        let d = tmp("folders-off");
        mkdir(&d, "Holiday 1", &["a.jpg", "b.jpg"]);
        let p = plan(&d, &Options::default(), SystemTime::now()).unwrap();
        assert!(p.moves.is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn folders_are_gathered_by_name_or_content() {
        let d = tmp("folders-on");
        for n in ["Project A", "Project B", "Project C"] {
            mkdir(&d, n, &["x.txt"]);
        }
        mkdir(&d, "Holiday pics", &["1.jpg", "2.jpg", "3.jpg", "notes.txt"]);
        mkdir(&d, "tool", &["main.rs", "Cargo.toml"]);
        mkdir(&d, "mixed stuff", &["a.zzz"]); // unclear: stays
        mkdir(&d, "Images", &["keep.jpg"]); // our own folder: never moved
        let opts = Options { folders: true, ..Options::default() };
        let p = plan(&d, &opts, SystemTime::now()).unwrap();
        let dest = |name: &str| rel(&p, name);
        assert_eq!(dest("Project A"), "Folders/Project/Project A");
        assert_eq!(dest("Project C"), "Folders/Project/Project C");
        assert_eq!(dest("Holiday pics"), "Folders/Images/Holiday pics");
        assert_eq!(dest("tool"), "Folders/Projects/tool");
        assert!(!p.moves.iter().any(|m| m.from.ends_with("mixed stuff") || m.from.ends_with("Images")));
        assert_eq!(p.skipped.folders, 1);
        // moving them and taking it back
        let log = tmp("folderlog").join("undo.json");
        let r = apply(&p);
        assert_eq!(r.done.len(), 5);
        assert!(d.join("Folders/Project/Project B/x.txt").is_file());
        assert!(d.join("mixed stuff").is_dir());
        record(&log, &d, &r.done, SystemTime::now()).unwrap();
        let u = undo_last(&log).unwrap();
        assert_eq!(u.restored, 5);
        assert!(d.join("Project B/x.txt").is_file() && d.join("tool/Cargo.toml").is_file());
        assert!(!d.join("Folders").exists());
        assert!(d.join("Images/keep.jpg").is_file());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_fresh_folder_is_left_alone() {
        let d = tmp("folders-fresh");
        let p = d.join("Just made");
        fs::create_dir(&p).unwrap();
        make(&p, "a.jpg", OLD);
        let plan = plan(&d, &Options { folders: true, ..Options::default() }, SystemTime::now()).unwrap();
        assert!(plan.moves.is_empty());
        assert_eq!(plan.skipped.too_new, 1);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn extensions_map_to_folders() {
        assert_eq!(category("JPG"), Some("Images"));
        assert_eq!(category("pdf"), Some("Documents"));
        assert_eq!(category("zip"), Some("Archives"));
        assert_eq!(category("exe"), Some("Programs"));
        assert_eq!(category("xyz"), None);
    }

    #[test]
    fn year_month_is_right() {
        assert_eq!(year_month(0), (1970, 1));
        assert_eq!(year_month(1_767_225_600), (2026, 1)); // 2026-01-01
        assert_eq!(year_month(1_767_225_599), (2025, 12));
        assert_eq!(year_month(951_782_400), (2000, 2)); // 2000-02-29
    }

    #[test]
    fn plan_skips_what_it_must() {
        let d = tmp("skip");
        make(&d, "a.png", OLD);
        make(&d, "b.pdf", OLD);
        make(&d, "c.crdownload", OLD);
        make(&d, "d.lnk", OLD);
        make(&d, "e.xyz", OLD);
        make(&d, "fresh.png", 5); // five seconds old
        make(&d, ".hidden.png", OLD);
        fs::create_dir(d.join("Projects")).unwrap();
        make(&d.join("Projects"), "inner.png", OLD);
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        let names: Vec<_> = p.moves.iter().map(|m| m.from.file_name().unwrap().to_string_lossy().to_string()).collect();
        assert_eq!(names, vec!["b.pdf", "a.png"]); // ordered by folder name, then file name
        assert_eq!(p.skipped.partial, 2);
        assert_eq!(p.skipped.too_new, 1);
        assert_eq!(p.skipped.unknown, 1);
        assert_eq!(p.skipped.hidden, if cfg!(windows) { 0 } else { 1 });
        // sub-folders are never entered
        assert!(d.join("Projects/inner.png").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn plan_changes_nothing_and_other_folder_works() {
        let d = tmp("other");
        make(&d, "a.xyz", OLD);
        let before: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
        let p = plan(&d, &Options { other_folder: true, ..flat() }, SystemTime::now()).unwrap();
        assert_eq!(p.moves[0].group, OTHER);
        let after: Vec<_> = fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(before, after);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn month_folders() {
        let d = tmp("month");
        make(&d, "a.png", OLD);
        let p = plan(&d, &Options { by_month: true, ..flat() }, SystemTime::now()).unwrap();
        let rel = p.moves[0].to.strip_prefix(&d).unwrap().to_string_lossy().replace('\\', "/");
        assert!(rel.starts_with("Images/") && rel.ends_with("/a.png") && rel.len() == "Images/2026-12/a.png".len(), "{rel}");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn never_overwrites() {
        let d = tmp("clash");
        make(&d, "a.png", OLD);
        fs::create_dir(d.join("Images")).unwrap();
        fs::write(d.join("Images/a.png"), b"already here").unwrap();
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        assert!(p.moves[0].to.ends_with("a (2).png"));
        let r = apply(&p);
        assert_eq!(r.done.len(), 1);
        assert_eq!(fs::read(d.join("Images/a.png")).unwrap(), b"already here");
        assert_eq!(fs::read(d.join("Images/a (2).png")).unwrap(), b"a.png");
        assert!(!d.join("a.png").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn something_appearing_after_the_preview_is_not_overwritten() {
        let d = tmp("late");
        make(&d, "a.png", OLD);
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        fs::create_dir(d.join("Images")).unwrap();
        fs::write(d.join("Images/a.png"), b"late arrival").unwrap();
        let r = apply(&p);
        assert_eq!(r.done.len(), 1);
        assert_eq!(fs::read(d.join("Images/a.png")).unwrap(), b"late arrival");
        assert!(d.join("Images/a (2).png").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn apply_then_undo_restores_everything() {
        let d = tmp("undo");
        let log = tmp("undolog").join("undo.json");
        make(&d, "a.png", OLD);
        make(&d, "b.pdf", OLD);
        make(&d, "c.mp3", OLD);
        let p = plan(&d, &Options { by_month: true, ..flat() }, SystemTime::now()).unwrap();
        let r = apply(&p);
        assert_eq!(r.done.len(), 3);
        record(&log, &d, &r.done, SystemTime::now()).unwrap();
        assert!(!d.join("a.png").exists());
        assert!(has_undo(&log));

        let u = undo_last(&log).unwrap();
        assert_eq!(u.restored, 3);
        for n in ["a.png", "b.pdf", "c.mp3"] {
            assert_eq!(fs::read(d.join(n)).unwrap(), n.as_bytes());
        }
        // the folders tidy made are gone again
        assert!(!d.join("Images").exists() && !d.join("Documents").exists() && !d.join("Music").exists());
        assert!(!has_undo(&log));
        assert!(undo_last(&log).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn undo_copes_with_changes_made_since() {
        let d = tmp("undo2");
        let log = tmp("undolog2").join("undo.json");
        make(&d, "a.png", OLD);
        make(&d, "b.png", OLD);
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        let r = apply(&p);
        record(&log, &d, &r.done, SystemTime::now()).unwrap();
        fs::remove_file(d.join("Images/a.png")).unwrap(); // you deleted one
        fs::write(d.join("b.png"), b"new file with the old name").unwrap(); // and made a new one
        let u = undo_last(&log).unwrap();
        assert_eq!((u.restored, u.missing), (1, 1));
        assert_eq!(fs::read(d.join("b.png")).unwrap(), b"new file with the old name");
        assert_eq!(fs::read(d.join("b (2).png")).unwrap(), b"b.png");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn unrelated_files_in_made_folders_keep_the_folder() {
        let d = tmp("keep");
        let log = tmp("keeplog").join("undo.json");
        make(&d, "a.png", OLD);
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        let r = apply(&p);
        record(&log, &d, &r.done, SystemTime::now()).unwrap();
        fs::write(d.join("Images/mine.png"), b"x").unwrap();
        undo_last(&log).unwrap();
        assert!(d.join("Images/mine.png").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn dangerous_folders_are_refused() {
        let d = tmp("root");
        let home = d.clone();
        assert!(check_root(&d, Some(&home)).is_err()); // the profile folder itself
        let sub = d.join("Downloads");
        fs::create_dir(&sub).unwrap();
        assert!(check_root(&sub, Some(&home)).is_ok());
        let sys = d.join("Windows");
        fs::create_dir(&sys).unwrap();
        assert!(check_root(&sys, None).is_err());
        assert!(check_root(Path::new("/"), None).is_err());
        assert!(check_root(&d.join("nope"), None).is_err());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn summary_lists_only_used_folders() {
        let d = tmp("sum");
        make(&d, "a.png", OLD);
        make(&d, "b.png", OLD);
        make(&d, "c.pdf", OLD);
        let p = plan(&d, &flat(), SystemTime::now()).unwrap();
        assert_eq!(p.summary(), vec![("Documents".to_string(), 1), ("Images".to_string(), 2)]);
        fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn indonesian_folder_names() {
        let d = tmp("id");
        for f in ["a.pdf", "b.jpg", "Screenshot 1.png", "Screenshot 2.png", "Screenshot 3.png", "c.mp3"] {
            make(&d, f, OLD);
        }
        let p = plan(&d, &Options { lang: Lang::Id, ..Options::default() }, SystemTime::now()).unwrap();
        assert_eq!(rel(&p, "a.pdf"), "Dokumen/PDF/a.pdf");
        assert_eq!(rel(&p, "b.jpg"), "Gambar/Foto/b.jpg");
        assert_eq!(rel(&p, "c.mp3"), "Musik/c.mp3");
        assert_eq!(rel(&p, "Screenshot 2.png"), "Gambar/Tangkapan Layar/Screenshot 2.png");
        assert!(p.summary().iter().any(|(g, _)| g == "Dokumen/PDF"));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn switching_language_reuses_the_folders_already_there() {
        let d = tmp("reuse");
        make(&d, "a.pdf", OLD);
        fs::create_dir_all(d.join("Documents/PDF")).unwrap(); // made by an earlier English tidy
        let p = plan(&d, &Options { lang: Lang::Id, ..Options::default() }, SystemTime::now()).unwrap();
        assert_eq!(rel(&p, "a.pdf"), "Documents/PDF/a.pdf");
        // and both spellings count as "our own" folders, which are never moved themselves
        fs::create_dir_all(d.join("Dokumen")).unwrap();
        let p = plan(&d, &Options { folders: true, ..Options::default() }, SystemTime::now()).unwrap();
        assert!(p.moves.iter().all(|m| !m.is_dir));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn messages_exist_in_both_languages() {
        for p in [Problem::NotFound, Problem::DriveRoot, Problem::UserFolder, Problem::SystemFolder, Problem::NothingToUndo, Problem::CannotOpen("x".into())] {
            assert_ne!(p.text(Lang::En), p.text(Lang::Id), "{p:?}");
        }
        assert_ne!(Reason::InUse.text(Lang::En), Reason::InUse.text(Lang::Id));
        assert_eq!(Lang::from_code(" ID\n"), Some(Lang::Id));
        assert_eq!(Lang::from_code("xx"), None);
    }

}
