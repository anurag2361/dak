//! The state of the window and everything that can happen to it. `view.rs` draws it.
use crate::editor::{BodyView, Editor, Known};
use crate::http;
use crate::migrate::{self, Found};
use crate::model::{self, Auth, Body, Collection, Env, Event, Item, Kv, Request, Scopes};
use crate::script::{self, Job, Outcome};
use crate::store::{self, Appearance, Doc, OpenTab, Sent, Settings};
use crate::{style, view};
use iced::futures::channel::oneshot;
use iced::keyboard::{self, Key, key::Named};
use iced::theme::Mode;
use iced::widget::{operation, pane_grid, scrollable, text_editor};
use iced::{Size, Subscription, Task, Theme, clipboard, event, system, window};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct App {
    pub dir: PathBuf,
    pub collections: Vec<Doc<Collection>>,
    pub envs: Vec<Doc<Env>>,
    pub globals: Env,
    pub settings: Settings,
    /// Oldest first.
    pub history: Vec<Sent>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    agent: ureq::Agent,
    /// Expanded collections and folders.
    pub open: HashSet<u64>,
    pub filter: String,
    pub show_history: bool,
    pub dialog: Option<Dialog>,
    pub notice: Option<String>,
    /// An import from Postman that is still running.
    pub migration: Option<Receiver<Result<Found, String>>>,
    /// Multi-line fields on screen. Their text is copied to the data after every edit.
    editors: Vec<(u64, Field, Editor)>,
    pub menu: Option<Menu>,
    /// The sidebar line or tab under the mouse.
    pub hover: Option<u64>,
    /// The sidebar line the mouse was pressed on.
    pub drag: Option<u64>,
    /// How far the sidebar is scrolled.
    pub scroll: f32,
    pub window: Size,
    mode: Mode,
    pub columns: pane_grid::State<Pane>,
    pub rows: pane_grid::State<Pane>,
    /// Open tabs changed and will be written to disk shortly, so a crash loses at most a moment of work.
    autosave: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pane {
    Sidebar,
    Main,
    Request,
    Response,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    Params,
    Auth,
    Headers,
    Body,
    Scripts,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Reply {
    Body,
    Headers,
    Tests,
    Console,
}

pub struct Tab {
    pub item: Item,
    pub dirty: bool,
    pub part: Part,
    /// Shows the script that runs after the response, not the one before the request.
    pub after_script: bool,
    pub reply: Reply,
    pub result: Option<(Outcome, BodyView)>,
    pub running: Option<Running>,
}

pub struct Running {
    result: Receiver<(Outcome, BodyView)>,
    cancel: Arc<AtomicBool>,
    pub started: Instant,
    /// Where script changes go, even if the user switches environment meanwhile.
    env: Option<PathBuf>,
    collection: Option<u64>,
}

impl Tab {
    fn new(item: Item, dirty: bool) -> Self {
        Self { item, dirty, part: Part::Params, after_script: true, reply: Reply::Body, result: None, running: None }
    }
    fn request(&mut self) -> &mut Request {
        self.item.request.get_or_insert_default()
    }
}

/// Variables, auth and scripts of a collection or folder while they are edited.
pub struct NodeDraft {
    pub id: u64,
    pub name: String,
    pub auth: Option<Auth>,
    pub event: Vec<Event>,
    /// `None` for folders, which have no variables.
    pub variable: Option<Vec<Kv>>,
    pub part: NodePart,
    pub after_script: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum NodePart {
    Variables,
    Auth,
    Scripts,
}

pub enum Dialog {
    Rename { id: u64, name: String },
    Delete { id: u64, name: String },
    CloseTab(u64),
    SaveAs { tab: u64, name: String, into: Option<u64> },
    Node(NodeDraft),
    Curl { text: String, error: String },
    /// `None` shows the globals.
    Envs { at: Option<usize>, confirm_delete: bool },
    /// Asks before reading anything from Postman.
    Migrate { places: Vec<PathBuf>, account: bool, key: String },
    Settings,
}

#[derive(Clone, PartialEq)]
pub enum Menu {
    Create,
    /// Actions for a sidebar line, shown at the height `y`.
    Line { id: u64, name: String, folder: bool, depth: usize, y: f32 },
}

/// The key/value table that a row belongs to.
#[derive(Clone, Copy, PartialEq)]
pub enum Table {
    Query,
    Path,
    Headers,
    UrlEncoded,
    FormData,
    /// Variables of the collection being edited.
    Collection,
    Env,
}

#[derive(Clone)]
pub enum Cell {
    On(bool),
    Key(String),
    Value(String),
    Secret,
    File(bool),
    Remove,
}

/// A multi-line text field.
#[derive(Clone, Copy, PartialEq)]
pub enum Field {
    Url,
    Body,
    Query,
    Variables,
    Before,
    After,
    Curl,
}

/// What the files from a file dialog are for. Numbers are tab or collection ids.
#[derive(Clone)]
pub enum Pick {
    Import,
    ImportFolder,
    ExportAll,
    Body(u64),
    Part(u64, usize),
    SaveResponse(u64),
    ExportCollection(u64),
    ExportEnv(usize),
}

#[derive(Clone)]
pub enum Message {
    // Window
    Split(pane_grid::ResizeEvent, bool),
    Resized(Size),
    Mode(Mode),
    Closing(window::Id),
    Hover(Option<u64>),
    Menu(Option<Menu>),
    Escape,
    FocusNext(bool),
    // Sidebar
    ShowHistory(bool),
    Filter(String),
    Scrolled(f32),
    Press(u64),
    Release(u64),
    DragEnd,
    OpenSent(usize),
    ClearHistory,
    Add { into: u64, folder: bool },
    AddCollection,
    Duplicate(u64),
    CopyCurl(u64),
    EditNode(u64),
    // Tabs
    New,
    Activate(usize),
    Close(usize),
    CloseActive,
    // Request
    Method(String),
    Send,
    Cancel,
    Save,
    Part(Part),
    Row(Table, usize, Cell),
    AuthKind(Option<&'static str>),
    AuthField(&'static str, String),
    BodyMode(&'static str),
    Language(&'static str),
    Format,
    AfterScript(bool),
    Edit(u64, Field, text_editor::Action),
    Undo(u64, Field, bool),
    // Response
    Reply(Reply),
    Select(text_editor::Action),
    Raw(bool),
    Find(String),
    FindNext,
    FocusFind,
    Page(usize),
    CopyResponse,
    // Dialogs
    Rename(u64, String),
    Delete(u64, String),
    ImportCurl,
    ShowEnvs,
    ShowSettings,
    ShowMigrate,
    Name(String),
    SaveInto(Option<u64>),
    NodePart(NodePart),
    EnvAt(Option<usize>),
    AddEnv,
    DeleteEnv,
    FromAccount(bool),
    ApiKey(String),
    NeverImport,
    Discard,
    Confirm,
    Dismiss,
    // Settings
    UseEnv(Option<usize>),
    VerifyTls(bool),
    FollowRedirects(bool),
    Timeout(String),
    Appearance(Appearance),
    ClearCookies,
    // Background work
    Pick(Pick),
    Picked(Pick, Vec<PathBuf>),
    Wake,
    Tick,
    Autosave,
}

pub fn run() -> iced::Result {
    let window = window::Settings {
        size: Size::new(1240.0, 800.0),
        min_size: Some(Size::new(820.0, 520.0)),
        exit_on_close_request: false,
        icon: window::icon::from_rgba(include_bytes!("../assets/icon.rgba").to_vec(), 64, 64).ok(),
        ..window::Settings::default()
    };
    let settings = iced::Settings {
        id: Some("dak".into()),
        fonts: style::FONTS.map(Into::into).into(),
        default_font: style::REGULAR,
        default_text_size: style::SIZE.into(),
        ..iced::Settings::default()
    };
    iced::application(App::new, App::update, view::view)
        .title("Dak")
        .settings(settings)
        .window(window)
        .theme(App::theme)
        .subscription(App::subscription)
        .run()
}

impl App {
    fn new() -> (Self, Task<Message>) {
        let mut app = Self::load(store::root());
        if app.settings.offer_import {
            let places = migrate::locate();
            if !places.is_empty() {
                app.dialog = Some(Dialog::Migrate { places, account: false, key: String::new() });
            }
        }
        app.sync_editors();
        (app, system::theme().map(Message::Mode))
    }

    fn theme(&self) -> Theme {
        style::theme(match self.settings.appearance {
            Appearance::System => self.mode,
            Appearance::Light => Mode::Light,
            Appearance::Dark => Mode::Dark,
        })
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            event::listen_with(shortcut),
            window::close_requests().map(Message::Closing),
            window::resize_events().map(|(_, size)| Message::Resized(size)),
            system::theme_changes().map(Message::Mode),
        ])
    }

    fn load(dir: PathBuf) -> Self {
        fn read<T: serde::de::DeserializeOwned>(path: PathBuf, errors: &mut Vec<String>) -> Option<T> {
            store::load(&path).unwrap_or_else(|e| {
                errors.push(e);
                None
            })
        }
        let mut errors = vec![];
        let settings: Settings = read(dir.join("settings.json"), &mut errors).unwrap_or_default();
        let mut app = Self {
            collections: store::load_dir(&dir.join("collections"), &mut errors),
            envs: store::load_dir(&dir.join("environments"), &mut errors),
            globals: read(dir.join("globals.json"), &mut errors).unwrap_or_else(|| Env::new("Globals")),
            history: store::load_history(&dir),
            agent: http::agent(&settings),
            settings,
            tabs: vec![],
            active: 0,
            open: HashSet::new(),
            filter: String::new(),
            show_history: false,
            dialog: None,
            notice: None,
            migration: None,
            editors: vec![],
            menu: None,
            hover: None,
            drag: None,
            scroll: 0.0,
            window: Size::new(1240.0, 800.0),
            mode: Mode::Dark,
            columns: split(pane_grid::Axis::Vertical, 0.22, Pane::Sidebar, Pane::Main),
            rows: split(pane_grid::Axis::Horizontal, 0.42, Pane::Request, Pane::Response),
            autosave: false,
            dir,
        };
        for tab in read::<Vec<OpenTab>>(app.dir.join("session.json"), &mut errors).unwrap_or_default() {
            let saved = tab.home.as_ref().and_then(|(file, path)| {
                let doc = app.collections.iter().find(|d| d.path.file_name() == file.file_name())?;
                let found = model::walk(&doc.data.item, path);
                let item = found.last().copied().filter(|_| found.len() == path.len())?;
                (item.request.is_some() && item.name == tab.item.name).then_some(item)
            });
            let dirty = tab.dirty || saved.is_none();
            let item = match saved {
                Some(saved) if tab.dirty => Item { id: saved.id, ..tab.item },
                Some(saved) => saved.clone(),
                None => tab.item,
            };
            app.tabs.push(Tab::new(item, dirty));
        }
        if let [only] = &app.collections[..] {
            app.open.insert(only.data.id);
        }
        if !errors.is_empty() {
            app.notice = Some(format!("Some files could not be read and were left untouched:\n{}", errors.join("\n")));
        }
        app
    }

    // ---- data ----

    /// Index of the collection that is, or contains, `id`.
    pub fn owner(&self, id: u64) -> Option<usize> {
        self.collections.iter().position(|d| d.data.id == id || model::find(&d.data.item, id).is_some())
    }

    /// The children of a collection or folder.
    fn children(&mut self, id: u64) -> Option<&mut Vec<Item>> {
        let at = self.owner(id)?;
        let collection = &mut self.collections[at].data;
        if collection.id == id {
            return Some(&mut collection.item);
        }
        model::find_mut(&mut collection.item, id)?.item.as_mut()
    }

    fn check(&mut self, result: std::io::Result<()>) {
        if let Err(e) = result {
            self.notice = Some(format!("Could not save: {e}"));
        }
    }

    fn save_collection(&mut self, at: usize) {
        let doc = &self.collections[at];
        let result = store::save(&doc.path, &doc.data);
        self.check(result);
    }

    /// `None` saves the globals.
    fn save_env(&mut self, at: Option<usize>) {
        let result = match at {
            Some(at) => store::save(&self.envs[at].path, &self.envs[at].data),
            None => store::save(&self.dir.join("globals.json"), &self.globals),
        };
        self.check(result);
    }

    fn save_settings(&mut self) {
        let result = store::save(&self.dir.join("settings.json"), &self.settings);
        self.check(result);
    }

    fn save_session(&mut self) {
        let home = |id| {
            let doc = &self.collections[self.owner(id)?];
            Some((doc.path.file_name()?.into(), model::path_to(&doc.data.item, id)?))
        };
        let open = |t: &Tab| OpenTab { item: t.item.clone(), dirty: t.dirty, home: home(t.item.id) };
        let tabs: Vec<OpenTab> = self.tabs.iter().map(open).collect();
        let result = store::save(&self.dir.join("session.json"), &tabs);
        self.check(result);
    }

    /// Names of all variables that have a value for an item.
    pub fn known(&self, id: u64) -> Known {
        let env = self.env_index().map(|at| &self.envs[at].data.values);
        let collection = self.owner(id).map(|at| &self.collections[at].data.variable);
        let rows = env.into_iter().chain(collection).chain([&self.globals.values]).flatten();
        rows.filter(|kv| kv.active()).map(|kv| kv.key.clone()).collect()
    }

    pub fn env_index(&self) -> Option<usize> {
        let name = self.settings.environment.as_ref()?;
        self.envs.iter().position(|d| d.path.file_name() == Some(name.as_os_str()))
    }

    /// The collection and folders around an item, outermost first.
    fn parents(&self, id: u64) -> (Option<&Collection>, Vec<&Item>) {
        let Some(at) = self.owner(id) else { return (None, vec![]) };
        let collection = &self.collections[at].data;
        let path = model::path_to(&collection.item, id).unwrap_or_default();
        let mut folders = model::walk(&collection.item, &path);
        folders.pop();
        (Some(collection), folders)
    }

    pub fn inherited_auth(&self, id: u64) -> Option<&Auth> {
        let (collection, folders) = self.parents(id);
        folders.iter().rev().find_map(|f| f.auth.as_ref()).or_else(|| collection?.auth.as_ref())
    }

    fn scopes(&self, id: u64) -> Scopes {
        Scopes {
            local: vec![],
            env: self.env_index().map(|at| self.envs[at].data.values.clone()).unwrap_or_default(),
            collection: self.owner(id).map(|at| self.collections[at].data.variable.clone()).unwrap_or_default(),
            globals: self.globals.values.clone(),
        }
    }

    fn open_tab(&mut self, item: Item, dirty: bool) {
        self.active = self.tabs.iter().position(|t| t.item.id == item.id).unwrap_or(self.tabs.len());
        if self.active == self.tabs.len() {
            self.tabs.push(Tab::new(item, dirty));
        }
    }

    fn close_tab(&mut self, at: usize) {
        if let Some(running) = &self.tabs[at].running {
            running.cancel.store(true, Ordering::Relaxed);
        }
        self.tabs.remove(at);
        if self.active > at || self.active == self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    fn save_tab(&mut self, at: usize) {
        let item = &self.tabs[at].item;
        let Some(owner) = self.owner(item.id) else {
            let into = self.collections.first().map(|d| d.data.id);
            let suggested = item.request.as_ref().map(suggest_name).filter(|_| item.name == new_request().name);
            let name = suggested.unwrap_or_else(|| item.name.clone());
            self.dialog = Some(Dialog::SaveAs { tab: item.id, name, into });
            return;
        };
        if let Some(saved) = model::find_mut(&mut self.collections[owner].data.item, item.id) {
            (saved.request, saved.event) = (item.request.clone(), item.event.clone());
            self.tabs[at].dirty = false;
            self.save_collection(owner);
        }
    }

    fn move_item(&mut self, what: u64, to: u64) {
        let (Some(from), Some(target)) = (self.owner(what), self.owner(to)) else { return };
        let moving = model::find(&self.collections[from].data.item, what);
        // A folder cannot go into itself.
        if what == to || moving.is_none_or(|i| model::find(i.item.as_deref().unwrap_or_default(), to).is_some()) {
            return;
        }
        let Some(item) = model::remove(&mut self.collections[from].data.item, what) else { return };
        if let Some(children) = self.children(to) {
            children.push(item);
            self.open.insert(to);
        } else {
            model::insert_after(&mut self.collections[target].data.item, to, item);
        }
        self.save_collection(target);
        if from != target {
            self.save_collection(from);
        }
    }

    fn add_env(&mut self, data: Env) {
        let path = store::new_path(&self.dir.join("environments"), &data.name);
        self.envs.push(Doc { path, data });
        self.save_env(Some(self.envs.len() - 1));
    }

    fn add_collection(&mut self, data: Collection) -> u64 {
        let id = data.id;
        let path = store::new_path(&self.dir.join("collections"), &data.info.name);
        self.collections.push(Doc { path, data });
        self.open.insert(id);
        self.save_collection(self.collections.len() - 1);
        id
    }

    fn rename(&mut self, id: u64, name: &str) {
        let Some(at) = self.owner(id) else { return };
        let data = &mut self.collections[at].data;
        if data.id == id {
            data.info.name = name.into();
        } else if let Some(item) = model::find_mut(&mut data.item, id) {
            item.name = name.into();
        }
        self.tabs.iter_mut().filter(|t| t.item.id == id).for_each(|t| t.item.name = name.into());
        self.save_collection(at);
    }

    fn delete(&mut self, id: u64) {
        let Some(at) = self.owner(id) else { return };
        let saved_tabs: Vec<bool> = self.tabs.iter().map(|t| self.owner(t.item.id).is_some()).collect();
        if self.collections[at].data.id == id {
            let doc = self.collections.remove(at);
            let result = std::fs::remove_file(doc.path);
            self.check(result);
        } else {
            model::remove(&mut self.collections[at].data.item, id);
            self.save_collection(at);
        }
        // Open tabs of deleted requests stay open as unsaved drafts.
        for (at, was_saved) in saved_tabs.into_iter().enumerate() {
            self.tabs[at].dirty |= was_saved && self.owner(self.tabs[at].item.id).is_none();
        }
    }

    /// Stores the variables that scripts changed.
    fn apply_changes(&mut self, changes: &[script::Change], running: &Running) {
        let env = self.envs.iter().position(|d| Some(&d.path) == running.env.as_ref());
        let collection = self.collections.iter().position(|d| Some(d.data.id) == running.collection);
        for change in changes {
            match (change.0.as_str(), env, collection) {
                ("env", Some(at), _) => script::apply(&mut self.envs[at].data.values, change),
                ("collection", _, Some(at)) => script::apply(&mut self.collections[at].data.variable, change),
                ("globals", ..) => script::apply(&mut self.globals.values, change),
                _ => {}
            }
        }
        let changed = |scope| changes.iter().any(|c| c.0 == scope);
        if env.is_some() && changed("env") {
            self.save_env(env);
        }
        if let (Some(at), true) = (collection, changed("collection")) {
            self.save_collection(at);
        }
        if changed("globals") {
            self.save_env(None);
        }
    }

    fn finish_migration(&mut self, found: Found) {
        self.add_new(
            found,
            "Nothing new was found. Collections that Postman keeps only in its cloud can be imported with \
             ➕ → Import from Postman → From my Postman account.",
        );
        self.settings.offer_import = false;
        self.save_settings();
    }

    /// Adds globals that do not exist yet.
    fn add_globals(&mut self, rows: Vec<Kv>) -> usize {
        let before = self.globals.values.len();
        for row in rows {
            if !self.globals.values.iter().any(|kv| kv.key == row.key) {
                self.globals.values.push(row);
            }
        }
        let added = self.globals.values.len() - before;
        if added > 0 {
            self.save_env(None);
        }
        added
    }

    /// Adds what is not here yet, so importing twice does not create copies.
    fn add_new(&mut self, found: Found, nothing: &str) {
        let id = |value: Option<&serde_json::Value>| value.and_then(|v| v.as_str()).map(String::from);
        let ids = |docs: &[Doc<Collection>]| docs.iter().filter_map(|d| id(d.data.info.extra.get("_postman_id"))).collect();
        let known: HashSet<String> = ids(&self.collections);
        let known_envs: HashSet<String> = self.envs.iter().filter_map(|d| id(d.data.extra.get("id"))).collect();
        // Without an id, the name has to do.
        let names: HashSet<String> = self.collections.iter().map(|d| d.data.info.name.clone()).collect();
        let env_names: HashSet<String> = self.envs.iter().map(|d| d.data.name.clone()).collect();
        let incomplete = found.incomplete();
        let (mut collections, mut requests, mut envs) = (0, 0, 0);
        for data in found.collections {
            if !id(data.info.extra.get("_postman_id")).map_or(names.contains(&data.info.name), |id| known.contains(&id)) {
                collections += 1;
                requests += count_requests(&data.item);
                let id = self.add_collection(data);
                self.open.remove(&id);
            }
        }
        for data in found.envs {
            if !id(data.extra.get("id")).map_or(env_names.contains(&data.name), |id| known_envs.contains(&id)) {
                envs += 1;
                self.add_env(data);
            }
        }
        let globals = self.add_globals(found.globals);
        let mut text = format!(
            "Imported {} with {}, and {}.",
            plural(collections, "collection"),
            plural(requests, "request"),
            plural(envs, "environment")
        );
        if incomplete > 0 {
            text += &format!(
                "\n\nOnly part of {} is stored on this computer, marked \"(incomplete)\". \
                 To get everything, use ➕ → Import from Postman → From my Postman account.",
                plural(incomplete, "collection")
            );
        }
        if globals > 0 {
            text += &format!("\n\nAdded {}.", plural(globals, "global variable"));
        }
        if collections + envs + globals == 0 {
            text = nothing.into();
        }
        if !found.errors.is_empty() {
            text += &format!("\n\nCould not be read:\n{}", found.errors.join("\n"));
        }
        self.notice = Some(text);
    }

    // ---- background work ----

    fn send(&mut self, at: usize) -> Task<Message> {
        let item = &self.tabs[at].item;
        let (id, Some(request)) = (item.id, item.request.clone()) else { return Task::none() };
        if self.tabs[at].running.is_some() {
            return Task::none();
        }
        let (collection, folders) = self.parents(id);
        let scripts = |listen: &str| {
            let outer = collection.iter().map(|c| ("Collection", &c.event));
            let all = outer.chain(folders.iter().map(|f| ("Folder", &f.event))).chain([("Request", &item.event)]);
            let code = all.map(|(from, events)| (from, model::script(events, listen).to_string()));
            code.filter(|(_, code)| !code.trim().is_empty()).collect()
        };
        let env = self.env_index().map(|at| &self.envs[at]);
        let cancel = Arc::<AtomicBool>::default();
        let job = Job {
            agent: self.agent.clone(),
            name: item.name.clone(),
            auth: request.auth.as_ref().or_else(|| self.inherited_auth(id)).cloned(),
            request,
            vars: self.scopes(id),
            env_name: env.map(|d| d.data.name.clone()),
            before: scripts("prerequest"),
            after: scripts("test"),
            follow_redirects: self.settings.follow_redirects,
            cancel: cancel.clone(),
        };
        let (env, collection) = (env.map(|d| d.path.clone()), collection.map(|c| c.id));
        let (sender, result) = channel();
        let work = move || {
            let outcome = script::run(job);
            let view = outcome.response.as_ref().map(|r| BodyView::new(&r.body)).unwrap_or_default();
            // Nobody listens any more when the user cancelled or closed the tab.
            let _ = sender.send((outcome, view));
        };
        self.tabs[at].running = Some(Running { result, cancel, started: Instant::now(), env, collection });
        self.save_session();
        Task::batch([background(work).map(|_| Message::Wake), after(Duration::from_secs(1), Message::Tick)])
    }

    /// Picks up finished requests.
    fn receive(&mut self) {
        if let Some(result) = self.migration.as_ref().and_then(|m| m.try_recv().ok()) {
            self.migration = None;
            match result {
                Ok(found) => {
                    self.dialog.take_if(|dialog| matches!(dialog, Dialog::Migrate { .. }));
                    self.finish_migration(found);
                }
                Err(e) => self.notice = Some(e),
            }
        }
        for at in 0..self.tabs.len() {
            let tab = &mut self.tabs[at];
            let Some(result) = tab.running.as_ref().and_then(|r| r.result.try_recv().ok()) else { continue };
            let Some(running) = tab.running.take() else { continue };
            let status = result.0.response.as_ref().ok().map(|r| r.status);
            let sent = Sent { time: now(), status, request: tab.request().clone() };
            if result.0.response.is_err() {
                tab.reply = Reply::Body;
            }
            self.apply_changes(&result.0.changes, &running);
            self.tabs[at].result = Some(result);

            let saved = store::append_history(&self.dir, &sent);
            self.check(saved);
            self.history.push(sent);
            if self.history.len() > store::HISTORY_LIMIT {
                self.history.remove(0);
            }
        }
    }

    /// Reads Postman in the background; `receive` picks up the result.
    fn migrate(&mut self, read: impl FnOnce() -> Result<Found, String> + Send + 'static) -> Task<Message> {
        let (sender, result) = channel();
        self.migration = Some(result);
        background(move || drop(sender.send(read()))).map(|_| Message::Wake)
    }

    // ---- editors ----

    /// Creates editors for the fields on screen and drops the others.
    fn sync_editors(&mut self) {
        let script = |after| if after { Field::After } else { Field::Before };
        let mut shown = vec![];
        if let Some(tab) = self.tabs.get(self.active) {
            shown.push((tab.item.id, Field::Url));
            let mode = tab.item.request.as_ref().and_then(|r| r.body.as_ref()).map_or("none", Body::mode);
            match (tab.part, mode) {
                (Part::Scripts, _) => shown.push((tab.item.id, script(tab.after_script))),
                (Part::Body, "raw") => shown.push((tab.item.id, Field::Body)),
                (Part::Body, "graphql") => shown.extend([(tab.item.id, Field::Query), (tab.item.id, Field::Variables)]),
                _ => {}
            }
        }
        match &self.dialog {
            Some(Dialog::Node(draft)) if draft.part == NodePart::Scripts => shown.push((draft.id, script(draft.after_script))),
            Some(Dialog::Curl { .. }) => shown.push((0, Field::Curl)),
            _ => {}
        }
        self.editors.retain(|(id, field, _)| shown.contains(&(*id, *field)));
        for (id, field) in shown {
            if self.editor(id, field).is_none() {
                let editor = Editor::new(self.field(id, field));
                self.editors.push((id, field, editor));
            }
        }
        // The URL also changes with the parameter table.
        for at in 0..self.editors.len() {
            let (id, field, editor) = &self.editors[at];
            let url = self.field(*id, *field);
            if *field == Field::Url && editor.content.text() != url {
                let url = url.to_string();
                self.editors[at].2.replace(&url);
            }
        }
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            let Some((Outcome { response: Ok(response), .. }, view)) = &mut tab.result else { continue };
            if at == self.active && tab.reply == Reply::Body {
                view.load(&response.body);
            } else {
                view.content = None;
            }
        }
    }

    pub fn editor(&self, id: u64, field: Field) -> Option<&Editor> {
        self.editors.iter().find(|e| (e.0, e.1) == (id, field)).map(|e| &e.2)
    }

    /// The stored text of a multi-line field.
    pub fn field(&self, id: u64, field: Field) -> &str {
        let (events, body): (&[Event], _) = match (&self.dialog, self.tabs.iter().find(|t| t.item.id == id)) {
            (Some(Dialog::Curl { text, .. }), _) if field == Field::Curl => return text,
            (Some(Dialog::Node(draft)), _) if draft.id == id => (&draft.event, None),
            (_, Some(tab)) => (&tab.item.event, tab.item.request.as_ref().and_then(|r| r.body.as_ref())),
            _ => return "",
        };
        let graphql = body.and_then(|b| b.graphql.as_ref());
        match field {
            Field::Url => self.tabs.iter().find(|t| t.item.id == id).and_then(|t| t.item.request.as_ref()).map_or("", |r| &r.url.raw),
            Field::Before => model::script(events, "prerequest"),
            Field::After => model::script(events, "test"),
            Field::Body => body.map_or("", |b| &b.raw),
            Field::Query => graphql.map_or("", |g| &g.query),
            Field::Variables => graphql.map_or("", |g| &g.variables),
            Field::Curl => "",
        }
    }

    /// Runs an edit, then stores the new text.
    fn edit(&mut self, id: u64, field: Field, edit: impl FnOnce(&mut Editor) -> bool) -> Task<Message> {
        let Some((_, _, editor)) = self.editors.iter_mut().find(|e| (e.0, e.1) == (id, field)) else { return Task::none() };
        if !edit(editor) {
            return Task::none();
        }
        let text = editor.content.text();
        let listen = if field == Field::Before { "prerequest" } else { "test" };
        match &mut self.dialog {
            Some(Dialog::Curl { text: command, .. }) if field == Field::Curl => {
                *command = text;
                return Task::none();
            }
            Some(Dialog::Node(draft)) if draft.id == id => {
                *model::script_mut(&mut draft.event, listen) = text;
                return Task::none();
            }
            _ => {}
        }
        let Some(tab) = self.tabs.iter_mut().find(|t| t.item.id == id) else { return Task::none() };
        if matches!(field, Field::Before | Field::After) {
            *model::script_mut(&mut tab.item.event, listen) = text;
            return self.touched();
        }
        if field == Field::Url {
            match text.starts_with("curl ").then(|| http::from_curl(&text)) {
                Some(Ok(imported)) => {
                    *tab.request() = imported;
                    self.editors.retain(|e| e.1 == Field::Url);
                }
                _ => {
                    let url = &mut tab.request().url;
                    url.raw = if text.contains('\n') { text.lines().map(str::trim).collect() } else { text };
                    url.raw_edited();
                }
            }
            return self.touched();
        }
        let body = tab.request().body.get_or_insert_default();
        match field {
            Field::Query => body.graphql.get_or_insert_default().query = text,
            Field::Variables => body.graphql.get_or_insert_default().variables = text,
            _ => body.raw = text,
        }
        self.touched()
    }

    // ---- what the user can do ----

    fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.act(message);
        self.sync_editors();
        task
    }

    /// The active tab was edited.
    fn touched(&mut self) -> Task<Message> {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.dirty = true;
        }
        self.save_soon()
    }

    fn save_soon(&mut self) -> Task<Message> {
        if std::mem::replace(&mut self.autosave, true) {
            return Task::none();
        }
        after(Duration::from_secs(2), Message::Autosave)
    }

    /// Scrolls the tab strip to the active tab.
    fn show_tab(&mut self) -> Task<Message> {
        let x = self.active as f32 / self.tabs.len().saturating_sub(1).max(1) as f32;
        Task::batch([operation::snap_to("tabs", scrollable::RelativeOffset { x, y: 0.0 }), self.save_soon()])
    }

    fn tab(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    /// The response on screen and its body.
    fn response(&mut self) -> Option<(&mut BodyView, &[u8])> {
        let (outcome, view) = self.tab()?.result.as_mut()?;
        Some((view, &outcome.response.as_ref().ok()?.body))
    }

    fn table(&mut self, table: Table) -> Option<&mut Vec<Kv>> {
        match (table, &mut self.dialog) {
            (Table::Collection, Some(Dialog::Node(draft))) => return draft.variable.as_mut(),
            (Table::Env, Some(Dialog::Envs { at: Some(at), .. })) => return Some(&mut self.envs[*at].data.values),
            (Table::Env, _) => return Some(&mut self.globals.values),
            _ => {}
        }
        let request = self.tabs.get_mut(self.active)?.request();
        Some(match table {
            Table::Query => &mut request.url.query,
            Table::Path => &mut request.url.variable,
            Table::UrlEncoded => &mut request.body.get_or_insert_default().urlencoded,
            Table::FormData => &mut request.body.get_or_insert_default().formdata,
            _ => &mut request.headers,
        })
    }

    fn change_row(&mut self, table: Table, at: usize, cell: Cell) -> Task<Message> {
        let Some(rows) = self.table(table) else { return Task::none() };
        // The empty row at the end becomes real when something is typed into it.
        if at == rows.len() {
            rows.push(Kv::default());
        }
        let row = &mut rows[at];
        match cell {
            Cell::On(on) => row.disabled = !on,
            Cell::Key(key) => row.key = key,
            Cell::Value(value) => row.value = value,
            Cell::Secret => row.kind = Some(if row.is("secret") { "default" } else { "secret" }.into()),
            Cell::File(file) => row.kind = Some(if file { "file" } else { "text" }.into()),
            Cell::Remove => drop(rows.remove(at)),
        }
        match (table, &self.dialog) {
            (Table::Collection, _) => return Task::none(),
            (Table::Env, Some(Dialog::Envs { at, .. })) => {
                self.save_env(*at);
                return Task::none();
            }
            (Table::Query, _) => self.tab().into_iter().for_each(|tab| tab.request().url.query_edited()),
            _ => {}
        }
        self.touched()
    }

    /// The auth setting on screen: of a dialog if one is open, otherwise of the request.
    fn auth(&mut self) -> Option<&mut Option<Auth>> {
        if let Some(Dialog::Node(draft)) = &mut self.dialog {
            return Some(&mut draft.auth);
        }
        self.tabs.get_mut(self.active).map(|tab| &mut tab.request().auth)
    }

    fn auth_changed(&mut self) -> Task<Message> {
        if matches!(self.dialog, Some(Dialog::Node(_))) { Task::none() } else { self.touched() }
    }

    fn ask(&mut self, dialog: Dialog) -> Task<Message> {
        self.dialog = Some(dialog);
        // Only dialogs that ask for a name have this field.
        operation::focus("name")
    }

    fn act(&mut self, message: Message) -> Task<Message> {
        // A menu closes with whatever is chosen from it.
        if !matches!(message, Message::Hover(_) | Message::Wake | Message::Tick | Message::Autosave | Message::DragEnd) {
            self.menu = None;
        }
        match message {
            Message::Split(event, main) => {
                let ratio = event.ratio.clamp(0.12, 0.88);
                if main { &mut self.columns } else { &mut self.rows }.resize(event.split, ratio);
            }
            Message::Resized(size) => self.window = size,
            Message::Mode(mode) => {
                if mode != Mode::None {
                    self.mode = mode;
                }
            }
            Message::Closing(id) => {
                self.save_session();
                return window::close(id);
            }
            Message::Hover(id) => self.hover = id,
            Message::Menu(menu) => self.menu = menu,
            Message::Escape | Message::Dismiss => {
                if self.notice.take().is_none() {
                    self.dialog = None;
                }
            }
            Message::FocusNext(true) => return operation::focus_next(),
            Message::FocusNext(false) => return operation::focus_previous(),

            Message::ShowHistory(history) => {
                self.show_history = history;
                self.scroll = 0.0;
                return operation::snap_to("sidebar", scrollable::RelativeOffset::START);
            }
            Message::Filter(filter) => self.filter = filter,
            Message::Scrolled(offset) => self.scroll = offset,
            Message::Press(id) => self.drag = Some(id),
            Message::DragEnd => self.drag = None,
            Message::Release(id) => match self.drag.take() {
                Some(from) if from != id => self.move_item(from, id),
                Some(_) => return self.open_line(id),
                None => {}
            },
            Message::OpenSent(at) => {
                let request = self.history[at].request.clone();
                self.open_tab(Item::request(&suggest_name(&request), request), true);
                return self.show_tab();
            }
            Message::ClearHistory => {
                self.history.clear();
                let result = store::clear_history(&self.dir);
                self.check(result);
            }
            Message::Add { into, folder } => {
                let item = if folder { Item::folder("New folder") } else { new_request() };
                let copy = item.clone();
                let Some(children) = self.children(into) else { return Task::none() };
                children.push(item);
                self.open.insert(into);
                self.save_owner(into);
                if folder {
                    return self.ask(Dialog::Rename { id: copy.id, name: copy.name });
                }
                self.open_tab(copy, false);
                return self.show_tab();
            }
            Message::AddCollection => {
                let name = "New collection".to_string();
                let id = self.add_collection(Collection::new(&name));
                return self.ask(Dialog::Rename { id, name });
            }
            Message::Duplicate(id) => {
                let Some(at) = self.owner(id) else { return Task::none() };
                let items = &mut self.collections[at].data.item;
                if let Some(mut copy) = model::find(items, id).map(Item::duplicate) {
                    copy.name += " copy";
                    model::insert_after(items, id, copy);
                    self.save_collection(at);
                }
            }
            Message::CopyCurl(id) => {
                let open = self.tabs.iter().find(|t| t.item.id == id).map(|t| &t.item);
                let saved = || self.collections.iter().find_map(|d| model::find(&d.data.item, id));
                let Some(request) = open.or_else(saved).and_then(|i| i.request.as_ref()) else { return Task::none() };
                let auth = request.auth.as_ref().or_else(|| self.inherited_auth(id));
                match http::to_curl(request, auth, &self.scopes(id)) {
                    Ok(command) => return clipboard::write(command),
                    Err(e) => self.notice = Some(e),
                }
            }
            Message::EditNode(id) => self.edit_node(id),

            Message::New if self.is_blocked() => {}
            Message::New => {
                self.open_tab(new_request(), false);
                return Task::batch([self.show_tab(), operation::focus("url")]);
            }
            Message::Activate(at) => self.active = at,
            Message::CloseActive if self.is_blocked() || self.tabs.is_empty() => {}
            Message::CloseActive => return self.act(Message::Close(self.active)),
            Message::Close(at) if self.tabs[at].dirty => self.dialog = Some(Dialog::CloseTab(self.tabs[at].item.id)),
            Message::Close(at) => {
                self.close_tab(at);
                return self.save_soon();
            }

            Message::Method(method) => {
                self.tab().into_iter().for_each(|tab| tab.request().method = method.clone());
                return self.touched();
            }
            Message::Send if self.is_blocked() || self.tabs.is_empty() => {}
            Message::Send => return self.send(self.active),
            Message::Cancel => {
                if let Some(running) = self.tab().and_then(|tab| tab.running.take()) {
                    running.cancel.store(true, Ordering::Relaxed);
                }
            }
            Message::Save if self.is_blocked() || self.tabs.is_empty() => {}
            Message::Save => {
                self.save_tab(self.active);
                return Task::batch([self.save_soon(), operation::focus("name")]);
            }
            Message::Part(part) => self.tab().into_iter().for_each(|tab| tab.part = part),
            Message::Row(table, at, cell) => return self.change_row(table, at, cell),
            Message::AuthKind(kind) => {
                if let Some(auth) = self.auth() {
                    match kind {
                        Some(kind) => auth.get_or_insert_with(|| Auth::new(kind)).kind = kind.into(),
                        None => *auth = None,
                    }
                }
                return self.auth_changed();
            }
            Message::AuthField(name, value) => {
                self.auth().and_then(Option::as_mut).into_iter().for_each(|auth| auth.set(name, &value));
                return self.auth_changed();
            }
            Message::BodyMode(mode) => {
                if let Some(tab) = self.tab() {
                    tab.request().body.get_or_insert_with(|| Body::raw(String::new(), "json")).set_mode(mode);
                }
                return self.touched();
            }
            Message::Language(language) => {
                self.tab().into_iter().for_each(|tab| tab.request().body.get_or_insert_default().set_language(language));
                return self.touched();
            }
            Message::Format => {
                let Some(tab) = self.tab() else { return Task::none() };
                let (id, body) = (tab.item.id, tab.request().body.get_or_insert_default());
                match http::pretty_json(body.raw.as_bytes()).and_then(|b| String::from_utf8(b).ok()) {
                    Some(pretty) => {
                        let action = text_editor::Action::Edit(text_editor::Edit::Paste(Arc::new(pretty)));
                        return self.edit(id, Field::Body, |editor| {
                            editor.content.perform(text_editor::Action::SelectAll);
                            editor.perform(action)
                        });
                    }
                    None => self.notice = Some("The body is not valid JSON, so it was not formatted. Variables must be inside quotes.".into()),
                }
            }
            Message::AfterScript(after) => match (&mut self.dialog, self.tabs.get_mut(self.active)) {
                (Some(Dialog::Node(draft)), _) => draft.after_script = after,
                (_, Some(tab)) => tab.after_script = after,
                _ => {}
            },
            Message::Edit(id, field, action) => return self.edit(id, field, |editor| editor.perform(action)),
            Message::Undo(id, field, forward) => return self.edit(id, field, |editor| editor.undo(forward)),

            Message::Reply(reply) => self.tab().into_iter().for_each(|tab| tab.reply = reply),
            Message::Select(action) => {
                // The response can be selected and copied, but not changed.
                if let Some(content) = self.response().and_then(|(view, _)| view.content.as_mut())
                    && !action.is_edit()
                {
                    content.perform(action);
                }
            }
            Message::Raw(raw) => self.response().into_iter().for_each(|(view, body)| view.set_raw(raw, body)),
            Message::Find(find) => self.response().into_iter().for_each(|(view, body)| view.search(find.clone(), body)),
            Message::FindNext => self.response().into_iter().for_each(|(view, body)| view.next_match(body)),
            Message::FocusFind => return operation::focus("find"),
            Message::Page(page) => self.response().into_iter().for_each(|(view, _)| view.turn_page(page)),
            Message::CopyResponse => {
                if let Some((view, body)) = self.response() {
                    return clipboard::write(String::from_utf8_lossy(view.text(body)).into_owned());
                }
            }

            Message::Rename(id, name) => return self.ask(Dialog::Rename { id, name }),
            Message::Delete(id, name) => self.dialog = Some(Dialog::Delete { id, name }),
            Message::ImportCurl => self.dialog = Some(Dialog::Curl { text: String::new(), error: String::new() }),
            Message::ShowEnvs => self.dialog = Some(Dialog::Envs { at: self.env_index(), confirm_delete: false }),
            Message::ShowSettings => self.dialog = Some(Dialog::Settings),
            Message::ShowMigrate => {
                let places = migrate::locate();
                self.dialog = Some(Dialog::Migrate { account: places.is_empty(), places, key: String::new() });
            }
            Message::Name(new) => match &mut self.dialog {
                Some(Dialog::Rename { name, .. } | Dialog::SaveAs { name, .. }) => *name = new,
                Some(Dialog::Envs { at: Some(at), .. }) => {
                    let at = *at;
                    self.envs[at].data.name = new;
                    self.save_env(Some(at));
                }
                _ => {}
            },
            Message::SaveInto(target) => {
                if let Some(Dialog::SaveAs { into, .. }) = &mut self.dialog {
                    *into = target;
                }
            }
            Message::NodePart(new) => {
                if let Some(Dialog::Node(draft)) = &mut self.dialog {
                    draft.part = new;
                }
            }
            Message::EnvAt(at) => self.dialog = Some(Dialog::Envs { at, confirm_delete: false }),
            Message::AddEnv => {
                self.add_env(Env::new("New environment"));
                self.dialog = Some(Dialog::Envs { at: Some(self.envs.len() - 1), confirm_delete: false });
            }
            Message::DeleteEnv => match self.dialog {
                Some(Dialog::Envs { at: Some(at), confirm_delete: true }) => {
                    let doc = self.envs.remove(at);
                    let result = std::fs::remove_file(doc.path);
                    self.check(result);
                    self.dialog = Some(Dialog::Envs { at: None, confirm_delete: false });
                }
                Some(Dialog::Envs { ref mut confirm_delete, .. }) => *confirm_delete = true,
                _ => {}
            },
            Message::FromAccount(new) => {
                if let Some(Dialog::Migrate { account, .. }) = &mut self.dialog {
                    *account = new;
                }
            }
            Message::ApiKey(new) => {
                if let Some(Dialog::Migrate { key, .. }) = &mut self.dialog {
                    *key = new;
                }
            }
            Message::NeverImport => {
                self.dialog = None;
                self.settings.offer_import = false;
                self.save_settings();
            }
            Message::Discard => {
                if let Some(Dialog::CloseTab(id)) = self.dialog.take()
                    && let Some(at) = self.tabs.iter().position(|t| t.item.id == id)
                {
                    self.close_tab(at);
                    return self.save_soon();
                }
            }
            Message::Confirm => return self.confirm(),

            Message::UseEnv(at) => {
                self.settings.environment = at.and_then(|at| self.envs[at].path.file_name()).map(Into::into);
                self.save_settings();
            }
            Message::VerifyTls(on) => {
                self.settings.verify_tls = on;
                self.connection_changed();
            }
            Message::FollowRedirects(on) => {
                self.settings.follow_redirects = on;
                self.save_settings();
            }
            Message::Timeout(seconds) => {
                if let Ok(seconds) = if seconds.is_empty() { Ok(0) } else { seconds.parse() } {
                    self.settings.timeout = seconds;
                    self.connection_changed();
                }
            }
            Message::Appearance(appearance) => {
                self.settings.appearance = appearance;
                self.save_settings();
            }
            // A new agent starts with an empty cookie jar.
            Message::ClearCookies => self.agent = http::agent(&self.settings),

            Message::Pick(pick) => return self.open_files(pick),
            Message::Picked(pick, paths) => return self.use_files(pick, paths),
            Message::Wake => self.receive(),
            // Redraws the elapsed time while a request is running.
            Message::Tick => {
                if self.tabs.iter().any(|t| t.running.is_some()) {
                    return after(Duration::from_secs(1), Message::Tick);
                }
            }
            Message::Autosave => {
                self.autosave = false;
                self.save_session();
            }
        }
        Task::none()
    }

    /// Shortcuts do nothing behind a dialog.
    fn is_blocked(&self) -> bool {
        self.dialog.is_some() || self.notice.is_some()
    }

    fn save_owner(&mut self, id: u64) {
        if let Some(at) = self.owner(id) {
            self.save_collection(at);
        }
    }

    fn connection_changed(&mut self) {
        self.agent = http::agent(&self.settings);
        self.save_settings();
    }

    /// Opens a request, or folds a folder.
    fn open_line(&mut self, id: u64) -> Task<Message> {
        let found = self.owner(id).and_then(|at| model::find(&self.collections[at].data.item, id));
        if let Some(item) = found.filter(|item| item.request.is_some()).cloned() {
            self.open_tab(item, false);
            return self.show_tab();
        }
        if !self.open.remove(&id) {
            self.open.insert(id);
        }
        Task::none()
    }

    fn edit_node(&mut self, id: u64) {
        let Some(at) = self.owner(id) else { return };
        let c = &self.collections[at].data;
        let draft = |name: &str, auth: &Option<Auth>, event: &[Event], variable: Option<Vec<Kv>>| {
            let part = if variable.is_some() { NodePart::Variables } else { NodePart::Auth };
            let (name, auth, event) = (name.into(), auth.clone(), event.to_vec());
            Dialog::Node(NodeDraft { id, name, auth, event, variable, part, after_script: true })
        };
        self.dialog = if c.id == id {
            Some(draft(&c.info.name, &c.auth, &c.event, Some(c.variable.clone())))
        } else {
            model::find(&c.item, id).map(|f| draft(&f.name, &f.auth, &f.event, None))
        };
    }

    /// The main button of a dialog.
    fn confirm(&mut self) -> Task<Message> {
        let Some(dialog) = self.dialog.take() else { return Task::none() };
        match dialog {
            Dialog::Rename { name, .. } | Dialog::SaveAs { name, .. } if name.trim().is_empty() => {}
            Dialog::Rename { id, name } => self.rename(id, name.trim()),
            Dialog::Delete { id, .. } => self.delete(id),
            Dialog::CloseTab(id) => {
                let Some(at) = self.tabs.iter().position(|t| t.item.id == id) else { return Task::none() };
                self.save_tab(at);
                // An unsaved request asks for a name first and stays open.
                if !self.tabs[at].dirty {
                    self.close_tab(at);
                }
                return operation::focus("name");
            }
            Dialog::SaveAs { tab, name, into } => {
                let Some(at) = self.tabs.iter().position(|t| t.item.id == tab) else { return Task::none() };
                self.tabs[at].item.name = name.trim().into();
                self.tabs[at].dirty = false;
                let item = self.tabs[at].item.clone();
                let into = into.unwrap_or_else(|| self.add_collection(Collection::new("My collection")));
                self.children(into).into_iter().for_each(|children| children.push(item.clone()));
                self.open.insert(into);
                self.save_owner(into);
            }
            Dialog::Node(draft) => {
                let Some(at) = self.owner(draft.id) else { return Task::none() };
                let data = &mut self.collections[at].data;
                if let Some(rows) = draft.variable {
                    (data.auth, data.event, data.variable) = (draft.auth, draft.event, rows);
                } else if let Some(folder) = model::find_mut(&mut data.item, draft.id) {
                    (folder.auth, folder.event) = (draft.auth, draft.event);
                }
                self.save_collection(at);
            }
            Dialog::Curl { text, .. } => match http::from_curl(&text) {
                Ok(request) => {
                    self.open_tab(Item::request(&suggest_name(&request), request), true);
                    return self.show_tab();
                }
                Err(error) => self.dialog = Some(Dialog::Curl { text, error }),
            },
            Dialog::Migrate { places, account, key } => {
                let (agent, secret) = (self.agent.clone(), key.trim().to_string());
                self.dialog = Some(Dialog::Migrate { places: places.clone(), account, key });
                if account && secret.is_empty() {
                    return Task::none();
                }
                return if account {
                    self.migrate(move || migrate::from_account(&agent, "https://api.getpostman.com", &secret))
                } else {
                    self.migrate(move || Ok(migrate::from_disk(&places)))
                };
            }
            Dialog::Envs { .. } | Dialog::Settings => {}
        }
        Task::none()
    }

    // ---- files ----

    fn open_files(&self, pick: Pick) -> Task<Message> {
        let dialog = rfd::AsyncFileDialog::new();
        let save_as = match &pick {
            Pick::SaveResponse(_) => Some("response".to_string()),
            Pick::ExportCollection(id) => self.owner(*id).map(|at| store::file_name(&self.collections[at].data.info.name) + ".postman_collection.json"),
            Pick::ExportEnv(at) => Some(store::file_name(&self.envs[*at].data.name) + ".postman_environment.json"),
            _ => None,
        };
        let import = matches!(pick, Pick::Import);
        let folder = matches!(pick, Pick::ImportFolder | Pick::ExportAll);
        let files = async move {
            let files = match save_as {
                Some(name) => dialog.set_file_name(name).save_file().await.map(|file| vec![file]),
                None if folder => dialog.pick_folder().await.map(|folder| vec![folder]),
                None if import => dialog.add_filter("Postman export", &["json"]).pick_files().await,
                None => dialog.pick_files().await,
            };
            files.unwrap_or_default().iter().map(|file| file.path().to_path_buf()).collect()
        };
        Task::perform(files, move |paths| Message::Picked(pick.clone(), paths))
    }

    fn use_files(&mut self, pick: Pick, paths: Vec<PathBuf>) -> Task<Message> {
        let Some(first) = paths.first() else { return Task::none() };
        let result = match pick {
            Pick::Import => {
                self.import_files(&paths);
                Ok(())
            }
            Pick::ImportFolder => {
                let files = store::json_files(first, 3);
                self.add_new(migrate::from_files(&files), "Nothing new was found in this folder. What is already here was left as it is.");
                Ok(())
            }
            Pick::ExportAll => self.export_all(first),
            Pick::Body(id) | Pick::Part(id, _) => {
                let Some(at) = self.tabs.iter().position(|t| t.item.id == id) else { return Task::none() };
                let body = self.tabs[at].request().body.get_or_insert_default();
                match pick {
                    Pick::Part(_, row) if row < body.formdata.len() => {
                        body.formdata[row].src = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                    }
                    Pick::Body(_) => body.file.get_or_insert_default().src = first.to_string_lossy().into(),
                    _ => {}
                }
                self.tabs[at].dirty = true;
                return self.save_soon();
            }
            Pick::SaveResponse(id) => {
                let tab = self.tabs.iter().find(|t| t.item.id == id);
                let response = tab.and_then(|t| t.result.as_ref()?.0.response.as_ref().ok());
                response.map_or(Ok(()), |r| std::fs::write(first, &r.body))
            }
            Pick::ExportCollection(id) => {
                self.owner(id).map_or(Ok(()), |at| store::export_collection(first, &self.collections[at].data))
            }
            Pick::ExportEnv(at) => self.envs.get(at).map_or(Ok(()), |env| store::export_env(first, &env.data, "environment")),
        };
        self.check(result);
        Task::none()
    }

    fn export_all(&mut self, parent: &Path) -> std::io::Result<()> {
        let dir = store::export_all(parent, &self.collections, &self.envs, &self.globals)?;
        let requests = self.collections.iter().map(|d| count_requests(&d.data.item)).sum();
        let mut text = format!(
            "Exported {} with {}, and {} to:\n{}\n\n\
             To load them, drag this folder into Postman's Import window, or use ➕ → Import folder in Dak.\n\n\
             The files hold all variable values, including secret ones, so take care who you share them with.",
            plural(self.collections.len(), "collection"),
            plural(requests, "request"),
            plural(self.envs.len(), "environment"),
            dir.display()
        );
        let unsaved = self.tabs.iter().filter(|t| t.dirty).count();
        if unsaved > 0 {
            text += &format!("\n\nNot included: unsaved changes in {}. Save and export again to add them.", plural(unsaved, "open tab"));
        }
        self.notice = Some(text);
        Ok(())
    }

    fn import_files(&mut self, paths: &[PathBuf]) {
        let mut errors = vec![];
        for path in paths {
            let data = std::fs::read(path).map_err(|e| e.to_string());
            match data.and_then(|data| migrate::from_json(&data)) {
                Ok(found) => {
                    found.collections.into_iter().for_each(|data| _ = self.add_collection(data));
                    found.envs.into_iter().for_each(|data| self.add_env(data));
                    self.add_globals(found.globals);
                }
                Err(e) => errors.push(format!("{}: {e}", path.file_name().unwrap_or_default().to_string_lossy())),
            }
        }
        if !errors.is_empty() {
            self.notice = Some(errors.join("\n"));
        }
    }
}

/// One visible line of the collection tree.
pub struct Row<'a> {
    pub id: u64,
    pub depth: usize,
    pub name: &'a str,
    /// `None` for collections and folders.
    pub method: Option<&'a str>,
}

/// With a filter, shows every match together with the folders above it.
pub fn visible_rows<'a>(items: &'a [Item], depth: usize, open: &HashSet<u64>, filter: &str, rows: &mut Vec<Row<'a>>) {
    for item in items {
        let named = || item.name.to_lowercase().contains(filter);
        let method = item.request.as_ref().map(|r| r.method.as_str());
        let row = Row { id: item.id, depth, name: &item.name, method };
        if let Some(request) = &item.request {
            if named() || request.url.raw.to_lowercase().contains(filter) {
                rows.push(row);
            }
            continue;
        }
        let start = rows.len();
        rows.push(row);
        if !filter.is_empty() || open.contains(&item.id) {
            visible_rows(item.item.as_deref().unwrap_or_default(), depth + 1, open, filter, rows);
        }
        if rows.len() == start + 1 && !named() {
            rows.pop();
        }
    }
}

pub fn list_folders(items: &[Item], depth: usize, out: &mut Vec<(u64, String)>) {
    for item in items {
        if let Some(children) = &item.item {
            out.push((item.id, format!("{}{}", "    ".repeat(depth), item.name)));
            list_folders(children, depth + 1, out);
        }
    }
}

fn count_requests(items: &[Item]) -> usize {
    items.iter().map(|i| i.item.as_ref().map_or(1, |children| count_requests(children))).sum()
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn new_request() -> Item {
    Item::request("New request", Request::new("GET", ""))
}

/// Names a request after the path of its URL.
fn suggest_name(request: &Request) -> String {
    let url = request.url.raw.split(['?', '#']).next().unwrap_or_default();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = url.split_once('/').map_or("", |(_, path)| path).trim_matches('/');
    if path.is_empty() { url.trim_matches('/').to_string() } else { path.to_string() }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub fn ago(seconds: u64) -> String {
    match seconds {
        ..60 => "just now".into(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        _ => format!("{} days ago", seconds / 86_400),
    }
}

fn split(axis: pane_grid::Axis, ratio: f32, a: Pane, b: Pane) -> pane_grid::State<Pane> {
    let side = |pane| Box::new(pane_grid::Configuration::Pane(pane));
    pane_grid::State::with_configuration(pane_grid::Configuration::Split { axis, ratio, a: side(a), b: side(b) })
}

/// Runs slow work on its own thread.
fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    let (sender, result) = oneshot::channel();
    std::thread::spawn(move || drop(sender.send(work())));
    Task::future(result).then(|value| value.map_or_else(|_| Task::none(), Task::done))
}

fn after(delay: Duration, message: Message) -> Task<Message> {
    background(move || std::thread::sleep(delay)).map(move |_| message.clone())
}

fn shortcut(event: iced::Event, status: event::Status, _: window::Id) -> Option<Message> {
    let iced::Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat: false, .. }) = event else { return None };
    match key.as_ref() {
        Key::Named(Named::Escape) => Some(Message::Escape),
        Key::Named(Named::Tab) if status == event::Status::Ignored => Some(Message::FocusNext(!modifiers.shift())),
        Key::Named(Named::Enter) if modifiers.command() => Some(Message::Send),
        Key::Character(letter) if modifiers.command() && !modifiers.alt() => match letter {
            "s" => Some(Message::Save),
            "n" | "t" => Some(Message::New),
            "w" => Some(Message::CloseActive),
            "f" => Some(Message::FocusFind),
            _ => None,
        },
        _ => None,
    }
}
