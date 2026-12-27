//! Everything on disk is plain JSON: collections and environments use Postman's own export format.
use crate::model::{Collection, Env, Item, Request, SCHEMA};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

pub const HISTORY_LIMIT: usize = 200;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub verify_tls: bool,
    pub follow_redirects: bool,
    /// Seconds; 0 waits forever.
    pub timeout: u64,
    /// File name of the selected environment.
    pub environment: Option<PathBuf>,
    /// Ask at startup to import from an installed Postman.
    pub offer_import: bool,
    pub appearance: Appearance,
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Default for Settings {
    fn default() -> Self {
        Self { verify_tls: true, follow_redirects: true, timeout: 60, environment: None, offer_import: true, appearance: Appearance::System }
    }
}

/// Sent requests are stored with their `{{variables}}` unresolved, so secrets stay in the environment.
#[derive(Clone, Serialize, Deserialize)]
pub struct Sent {
    pub time: u64,
    pub status: Option<u16>,
    pub request: Request,
}

/// An open tab, saved so unsaved edits survive a restart.
#[derive(Serialize, Deserialize)]
pub struct OpenTab {
    pub item: Item,
    pub dirty: bool,
    /// Collection file and position inside it, if the request was saved before.
    pub home: Option<(PathBuf, Vec<usize>)>,
}

pub struct Doc<T> {
    pub path: PathBuf,
    pub data: T,
}

pub fn root() -> PathBuf {
    let var = |name| env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(dir) = var("DAK_DIR") {
        return dir;
    }
    let parent = match env::consts::OS {
        "macos" => var("HOME").map(|home| home.join("Library/Application Support")),
        "windows" => var("APPDATA"),
        _ => var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config"))),
    };
    parent.map_or_else(|| "dak-data".into(), |parent| renamed(&parent))
}

/// Moves the data from before the app was renamed, or keeps using it there if that fails.
fn renamed(parent: &Path) -> PathBuf {
    let (old, new) = (parent.join("api-client"), parent.join("dak"));
    if !new.exists() && old.exists() && fs::rename(&old, &new).is_err() { old } else { new }
}

/// New files are readable only by the user, because they can hold tokens.
fn private(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options.create(true)
}

/// Writes to a temporary file first, so a crash never leaves a half-written one.
pub fn save<T: Serialize>(path: &Path, data: &T) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    let mut out = BufWriter::new(private(fs::OpenOptions::new().write(true).truncate(true)).open(&temp)?);
    serde_json::to_writer_pretty(&mut out, data)?;
    out.flush()?;
    fs::rename(temp, path)
}

/// `Ok(None)` when the file does not exist yet.
pub fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let bytes = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other.map_err(|e| format!("{}: {e}", path.display()))?,
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|e| format!("{}: {e}", path.display()))
}

/// Loads every JSON file in `dir`. Broken files are reported and left alone.
pub fn load_dir<T: DeserializeOwned>(dir: &Path, errors: &mut Vec<String>) -> Vec<Doc<T>> {
    let Ok(entries) = fs::read_dir(dir) else { return vec![] };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.retain(|p| p.extension().is_some_and(|e| e == "json"));
    paths.sort();
    let mut docs = Vec::with_capacity(paths.len());
    for path in paths {
        match load(&path) {
            Ok(Some(data)) => docs.push(Doc { path, data }),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }
    docs
}

/// A file name for a new document that does not clash with existing ones.
pub fn new_path(dir: &Path, name: &str) -> PathBuf {
    let slug: String = name.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect();
    dir.join(format!("{slug}-{:08x}.json", fastrand::u32(..)))
}

/// A name that every system accepts as a file name.
pub fn file_name(name: &str) -> String {
    let allowed = |c: char| !c.is_control() && !r#"/\:*?"<>|"#.contains(c);
    let name: String = name.chars().map(|c| if allowed(c) { c } else { '-' }).take(100).collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() { "Untitled".into() } else { name.into() }
}

/// The first of "name", "name 2", "name 3" that is not taken yet.
fn free_path(dir: &Path, name: &str, ending: &str) -> PathBuf {
    let numbered = (2..).map(|n| dir.join(format!("{name} {n}{ending}")));
    let mut paths = std::iter::once(dir.join(format!("{name}{ending}"))).chain(numbered);
    paths.find(|path| !path.exists()).unwrap_or_default()
}

/// Postman refuses collections that do not name their format.
pub fn export_collection(path: &Path, data: &Collection) -> io::Result<()> {
    if !data.info.schema.is_empty() {
        return save(path, data);
    }
    let mut data = data.clone();
    data.info.schema = SCHEMA.into();
    save(path, &data)
}

/// `scope` tells Postman whether it is an "environment" or "globals".
pub fn export_env(path: &Path, data: &Env, scope: &str) -> io::Result<()> {
    let mut data = data.clone();
    data.extra.insert("_postman_variable_scope".into(), scope.into());
    save(path, &data)
}

/// Writes everything into a new folder in `parent`, one file each, because that is what Postman can import.
pub fn export_all(parent: &Path, collections: &[Doc<Collection>], envs: &[Doc<Env>], globals: &Env) -> io::Result<PathBuf> {
    let dir = free_path(parent, "Dak export", "");
    fs::create_dir(&dir)?;
    for Doc { data, .. } in collections {
        export_collection(&free_path(&dir, &file_name(&data.info.name), ".postman_collection.json"), data)?;
    }
    for Doc { data, .. } in envs {
        export_env(&free_path(&dir, &file_name(&data.name), ".postman_environment.json"), data, "environment")?;
    }
    if !globals.values.is_empty() {
        export_env(&dir.join("Globals.postman_globals.json"), globals, "globals")?;
    }
    Ok(dir)
}

/// All JSON files in a folder and the folders inside it.
pub fn json_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    paths.sort();
    let files = paths.into_iter().flat_map(|path| {
        if path.is_dir() && depth > 0 { json_files(&path, depth - 1) } else { vec![path] }
    });
    files.filter(|path| path.extension().is_some_and(|e| e.eq_ignore_ascii_case("json"))).collect()
}

/// History is a file with one JSON object per line, so sending only appends to it.
pub fn append_history(dir: &Path, sent: &Sent) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let mut file = private(fs::OpenOptions::new().append(true)).open(dir.join("history.jsonl"))?;
    file.write_all((serde_json::to_string(sent)? + "\n").as_bytes())
}

/// Reads the newest entries and drops older ones from the file.
pub fn load_history(dir: &Path) -> Vec<Sent> {
    let path = dir.join("history.jsonl");
    let text = fs::read_to_string(&path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let recent = &lines[lines.len().saturating_sub(HISTORY_LIMIT)..];
    if recent.len() < lines.len() {
        // Failing to trim is harmless; the next start tries again.
        let _ = fs::write(&path, recent.join("\n") + "\n");
    }
    recent.iter().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

pub fn clear_history(dir: &Path) -> io::Result<()> {
    match fs::remove_file(dir.join("history.jsonl")) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_can_be_read_back() {
        let parent = env::temp_dir().join(format!("dak-test-{:x}", fastrand::u64(..)));
        fs::create_dir_all(&parent).unwrap();
        let doc = |data| Doc { path: PathBuf::new(), data };
        let mut unnamed_format = Collection::new("a/b: c?");
        unnamed_format.info.schema.clear();
        let collections = [doc(unnamed_format), doc(Collection::new("a-b- c-"))];
        let mut globals = Env::new("Globals");
        globals.values.push(crate::model::Kv::new("g", "1"));
        let envs = [Doc { path: PathBuf::new(), data: Env::new("Dev") }];

        let dir = export_all(&parent, &collections, &envs, &globals).unwrap();
        let names: Vec<_> = json_files(&dir, 0).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let expected = [
            "Dev.postman_environment.json",
            "Globals.postman_globals.json",
            "a-b- c- 2.postman_collection.json",
            "a-b- c-.postman_collection.json",
        ];
        assert_eq!(names, expected);
        let found = crate::migrate::from_files(&json_files(&parent, 3));
        assert_eq!((found.collections.len(), found.envs.len(), found.globals.len()), (2, 1, 1));
        assert!(found.collections.iter().all(|c| c.info.schema == SCHEMA) && found.errors.is_empty());
        assert!(export_all(&parent, &[], &[], &globals).unwrap().ends_with("Dak export 2"));
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn data_moves_to_the_new_name_once() {
        let parent = env::temp_dir().join(format!("dak-test-{:x}", fastrand::u64(..)));
        let (old, new) = (parent.join("api-client"), parent.join("dak"));
        assert_eq!(renamed(&parent), new);
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "1").unwrap();
        assert_eq!(renamed(&parent), new);
        assert!(!old.exists());
        // An old folder that appears later never replaces the new one.
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("settings.json"), "2").unwrap();
        assert_eq!(renamed(&parent), new);
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "1");
        fs::remove_dir_all(parent).unwrap();
    }
}
