//! Draws the window. Nothing here changes data; every control sends a `Message` to `App::update`.
use crate::app::{
    App, Cell, Dialog, Field, Menu, Message, NodeDraft, NodePart, Pane, Part, Pick, Reply, Row, Tab, Table, ago,
    list_folders, now, visible_rows,
};
use crate::editor::{self, BodyView, Colors, Known, Paint, Syntax};
use crate::http::Response;
use crate::model::{Auth, Body, Kv};
use crate::script::Outcome;
use crate::store::{Appearance, Sent};
use crate::style::{self, MONO, SMALL, STRONG, Tone, glyph, icon, label};
use iced::advanced::text::{Paragraph as _, Span};
use iced::keyboard::{Key, key::Named};
use iced::widget::{
    Column, Space, button, checkbox, column, container, mouse_area, opaque, pane_grid, pick_list, pin, responsive, row,
    rule, scrollable, space, stack, text, text_editor, text_input, tooltip,
};
use iced::{Center, Element, Fill, Padding, Shrink, border, mouse};
use std::fmt;

type Paragraph = <iced::Renderer as iced::advanced::text::Renderer>::Paragraph;

const LINE: f32 = 28.0;
/// Height of the sidebar above its list.
const SIDEBAR_TOP: f32 = 88.0;
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const BODY_MODES: [(&str, &str); 6] = [
    ("none", "None"),
    ("raw", "Raw"),
    ("urlencoded", "Form"),
    ("formdata", "Multipart"),
    ("file", "File"),
    ("graphql", "GraphQL"),
];
const LANGUAGES: [(&str, &str); 5] =
    [("json", "JSON"), ("text", "Text"), ("xml", "XML"), ("html", "HTML"), ("javascript", "JavaScript")];
const AUTH_KINDS: [(&str, &str); 5] = [
    ("noauth", "No auth"),
    ("bearer", "Bearer token"),
    ("basic", "Basic auth"),
    ("apikey", "API key"),
    ("oauth2", "OAuth 2.0 token"),
];

type View<'a> = Element<'a, Message>;

pub fn view(app: &App) -> View<'_> {
    let columns = pane_grid(&app.columns, |_, pane, _| {
        pane_grid::Content::new(match pane {
            Pane::Sidebar => sidebar(app),
            _ => main_area(app),
        })
    })
    .on_resize(6, |event| Message::Split(event, true));

    // The line under the mouse hears about a release first, so this only ends drags that led nowhere.
    let window = mouse_area(container(columns).style(style::window).width(Fill).height(Fill)).on_release(Message::DragEnd);
    let mut layers = stack![window];
    if let Some(menu) = &app.menu {
        layers = layers.push(menu_layer(app, menu));
    }
    if let Some(notice) = &app.notice {
        let text = scrollable(text(notice)).style(style::scroll);
        let ok = row![space::horizontal(), main_button("OK", Tone::Accent, Some(Message::Dismiss))];
        layers = layers.push(modal(column![container(text).max_height(360), ok].spacing(16).width(460)));
    } else if let Some(dialog) = &app.dialog {
        layers = layers.push(modal(dialog_view(app, dialog)));
    }
    layers.into()
}

// ---- small parts ----

/// An option of a drop-down list.
#[derive(Clone, PartialEq)]
struct Choice<T> {
    value: T,
    label: String,
}

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn drop_down<'a, T: Clone + PartialEq + 'a>(
    options: Vec<Choice<T>>,
    current: &T,
    on_pick: impl Fn(T) -> Message + 'a,
) -> pick_list::PickList<'a, Choice<T>, Vec<Choice<T>>, Choice<T>, Message> {
    let selected = options.iter().find(|option| option.value == *current).cloned();
    pick_list(options, selected, move |choice| on_pick(choice.value))
        .text_size(style::SIZE)
        .padding([5, 10])
        .style(style::select)
        .menu_style(style::options)
}

fn choices(list: &[(&'static str, &str)]) -> Vec<Choice<&'static str>> {
    list.iter().map(|(value, label)| Choice { value: *value, label: label.to_string() }).collect()
}

fn icon_button<'a>(glyph: char, hint: &'a str, message: Message) -> View<'a> {
    let button = button(icon(glyph, Tone::Muted)).padding(6).style(style::ghost).on_press(message);
    tooltip(button, container(text(hint).size(SMALL)).padding([4, 8]).style(style::card), tooltip::Position::Bottom).into()
}

fn soft_button(label: &str, message: Option<Message>) -> button::Button<'_, Message> {
    button(text(label)).padding([5, 12]).style(style::soft).on_press_maybe(message)
}

fn main_button(label: &str, tone: Tone, message: Option<Message>) -> button::Button<'_, Message> {
    button(text(label).font(STRONG)).padding([6, 16]).style(style::solid(tone)).on_press_maybe(message)
}

fn segment<'a>(label: &'a str, selected: bool, message: Message) -> button::Button<'a, Message> {
    button(text(label)).padding([4, 10]).style(style::choice(selected)).on_press(message)
}

/// Section titles with a line under the selected one.
fn sections<'a, T: Copy + PartialEq + 'a>(
    options: Vec<(T, String)>,
    current: T,
    select: impl Fn(T) -> Message,
) -> iced::widget::Row<'a, Message> {
    row(options.into_iter().map(|(value, name)| {
        let selected = value == current;
        let title = button(text(name).font(if selected { STRONG } else { style::REGULAR })).padding([6, 10]);
        let title = title.style(style::section(selected)).on_press(select(value));
        let line = container(space().height(2)).width(Fill).style(style::underline(selected));
        container(column![title, line].width(Shrink)).into()
    }))
}

fn chip<'a>(content: String, tone: Tone) -> View<'a> {
    container(label(content, tone).size(SMALL).font(STRONG)).padding([3, 8]).style(style::chip(tone)).into()
}

fn method_label(method: &str) -> View<'_> {
    let short = match method {
        "DELETE" => "DEL",
        "OPTIONS" => "OPT",
        other => other,
    };
    label(short, Tone::of_method(method)).font(STRONG).size(10.5).width(38).wrapping(text::Wrapping::None).into()
}

fn scroll<'a>(content: impl Into<View<'a>>) -> scrollable::Scrollable<'a, Message> {
    let bar = scrollable::Scrollbar::new().width(8).scroller_width(6).margin(1);
    scrollable(content).direction(scrollable::Direction::Vertical(bar)).style(style::scroll)
}

fn line<'a>() -> View<'a> {
    rule::horizontal(1).style(style::divider).into()
}

/// A page that has nothing to show yet.
fn hint<'a>(message: String) -> View<'a> {
    container(label(message, Tone::Muted)).center(Fill).into()
}

// ---- sidebar ----

fn sidebar(app: &App) -> View<'_> {
    let head = row![
        segment("Collections", !app.show_history, Message::ShowHistory(false)),
        segment("History", app.show_history, Message::ShowHistory(true)),
        space::horizontal(),
        icon_button(glyph::PLUS, "New or import", Message::Menu(Some(Menu::Create))),
    ];
    let search = row![
        icon(glyph::SEARCH, Tone::Muted).size(13),
        text_input("Filter", &app.filter).on_input(Message::Filter).padding([6, 0]).style(style::bare_input),
    ];
    let search = container(search.spacing(8).align_y(Center)).padding([0, 10]).style(style::field_box);
    let list = if app.show_history { history(app) } else { tree(app) };
    let top = column![head.spacing(2).align_y(Center), search].spacing(10);
    let content = column![container(top).height(SIDEBAR_TOP - 12.0), list];
    container(content).padding(Padding::from([12, 8]).bottom(0)).width(Fill).height(Fill).style(style::panel).into()
}

/// A scrolling list that only builds the lines on screen.
fn long_list<'a>(app: &App, count: usize, line: impl Fn(usize) -> View<'a>) -> View<'a> {
    let first = ((app.scroll / LINE) as usize).min(count);
    let last = (first + (app.window.height / LINE) as usize + 2).min(count);
    let gap = |lines: usize| space().height(lines as f32 * LINE);
    let lines = Column::with_children((first..last).map(line));
    scroll(column![gap(first), lines, gap(count - last)])
        .id("sidebar")
        .on_scroll(|viewport| Message::Scrolled(viewport.absolute_offset().y))
        .height(Fill)
        .into()
}

fn history(app: &App) -> View<'_> {
    if app.history.is_empty() {
        return hint("Requests you send appear here.".into());
    }
    let filter = app.filter.trim().to_lowercase();
    let found: Vec<(usize, &Sent)> =
        app.history.iter().enumerate().rev().filter(|(_, s)| s.request.url.raw.to_lowercase().contains(&filter)).collect();
    let count = found.len();
    let list = long_list(app, count, |at| {
        let (index, Sent { time, status, request }) = found[at];
        let tone = status.map_or(Tone::Red, Tone::of_status);
        let result = label(status.map_or("failed".into(), |s| s.to_string()), tone).size(SMALL);
        let url = container(text(&request.url.raw).wrapping(text::Wrapping::None)).width(Fill).clip(true);
        let when = label(ago(now().saturating_sub(*time)), Tone::Muted).size(SMALL);
        let content = row![method_label(&request.method), url, result, when].spacing(6).align_y(Center);
        button(content).height(LINE).padding([0, 8]).style(style::ghost).on_press(Message::OpenSent(index)).into()
    });
    let clear = button(label("Clear history", Tone::Muted).size(SMALL)).style(style::ghost).on_press(Message::ClearHistory);
    column![list, clear].into()
}

fn tree(app: &App) -> View<'_> {
    if app.collections.is_empty() {
        let start = column![
            text("No collections yet").font(STRONG),
            label("Copy them from Postman, or import exported files.", Tone::Muted),
            soft_button("Import from Postman", Some(Message::ShowMigrate)),
            soft_button("Import files", Some(Message::Pick(Pick::Import))),
        ];
        return container(start.spacing(10)).padding(8).into();
    }
    let filter = app.filter.trim().to_lowercase();
    let mut rows = vec![];
    for doc in &app.collections {
        let (data, start) = (&doc.data, rows.len());
        rows.push(Row { id: data.id, depth: 0, name: &data.info.name, method: None });
        if !filter.is_empty() || app.open.contains(&data.id) {
            visible_rows(&data.item, 1, &app.open, &filter, &mut rows);
        }
        if rows.len() == start + 1 && !data.info.name.to_lowercase().contains(&filter) {
            rows.pop();
        }
    }
    let current = app.tabs.get(app.active).map(|tab| tab.item.id);
    long_list(app, rows.len(), |at| tree_line(app, &rows[at], at, current, !filter.is_empty()))
}

fn tree_line<'a>(app: &App, line: &Row<'a>, at: usize, current: Option<u64>, filtered: bool) -> View<'a> {
    let Row { id, depth, name, method } = *line;
    let hovered = app.hover == Some(id);
    let marker: View = match method {
        Some(method) => method_label(method),
        None => {
            let open = filtered || app.open.contains(&id);
            let arrow = if open { glyph::DOWN } else { glyph::RIGHT };
            let folder = if open { glyph::FOLDER_OPEN } else { glyph::FOLDER };
            let arrow = icon(arrow, Tone::Muted).size(12);
            if depth == 0 { arrow.into() } else { row![arrow, icon(folder, Tone::Muted).size(14)].spacing(5).into() }
        }
    };
    let font = if depth == 0 { STRONG } else { style::REGULAR };
    let title = container(text(name).font(font).wrapping(text::Wrapping::None)).width(Fill).clip(true);
    let mut content = row![space().width(depth as f32 * 14.0), marker, title].spacing(6).align_y(Center);

    let y = SIDEBAR_TOP + (at + 1) as f32 * LINE - app.scroll;
    let menu = Message::Menu(Some(Menu::Line { id, name: name.into(), folder: method.is_none(), depth, y }));
    if hovered {
        let more = button(icon(glyph::MORE, Tone::Muted).size(14)).padding(4).style(style::ghost);
        content = content.push(more.on_press(menu.clone()));
    }
    // While dragging, the line under the mouse is where the item will go.
    let target = hovered && app.drag.is_some_and(|dragged| dragged != id);
    let content = container(content).padding(Padding::from([0, 6])).width(Fill).height(LINE).align_y(Center);
    let area = mouse_area(content.style(style::line(current == Some(id), hovered, target)))
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .on_release(Message::Release(id))
        .on_right_press(menu)
        .interaction(mouse::Interaction::Pointer);
    // Collections themselves cannot be moved, only opened.
    area.on_press(Message::Press(id)).into()
}

fn menu_layer<'a>(app: &App, menu: &Menu) -> View<'a> {
    let item = |name: &'static str, message: Message| -> View<'a> {
        button(text(name)).width(Fill).padding([6, 12]).style(style::ghost).on_press(message).into()
    };
    let (x, y, items) = match menu {
        Menu::Create => {
            let items = vec![
                item("New request", Message::New),
                item("New collection", Message::AddCollection),
                line(),
                item("Import from Postman", Message::ShowMigrate),
                item("Import files", Message::Pick(Pick::Import)),
                item("Import folder", Message::Pick(Pick::ImportFolder)),
                item("Import cURL", Message::ImportCurl),
                line(),
                item("Export everything", Message::Pick(Pick::ExportAll)),
            ];
            (60.0, 48.0, items)
        }
        Menu::Line { id, name, folder, depth, y } => {
            let (id, name) = (*id, name.clone());
            let mut items = vec![];
            if *folder {
                items.push(item("Add request", Message::Add { into: id, folder: false }));
                items.push(item("Add folder", Message::Add { into: id, folder: true }));
                let settings = if *depth == 0 { "Variables, auth and scripts" } else { "Auth and scripts" };
                items.push(item(settings, Message::EditNode(id)));
            } else {
                items.push(item("Copy as cURL", Message::CopyCurl(id)));
            }
            items.push(item("Rename", Message::Rename(id, name.clone())));
            items.push(match depth {
                0 => item("Export", Message::Pick(Pick::ExportCollection(id))),
                _ => item("Duplicate", Message::Duplicate(id)),
            });
            items.push(line());
            items.push(item("Delete", Message::Delete(id, name)));
            (90.0, *y, items)
        }
    };
    let height = items.len() as f32 * 30.0 + 12.0;
    let y = y.min(app.window.height - height).max(0.0);
    let card = container(Column::with_children(items).width(210)).padding(5).style(style::card);
    let outside = mouse_area(space().width(Fill).height(Fill));
    let outside = outside.on_press(Message::Menu(None)).on_right_press(Message::Menu(None));
    stack![opaque(outside), pin(opaque(card)).x(x).y(y)].into()
}

// ---- tabs and request ----

fn main_area(app: &App) -> View<'_> {
    let strip = container(tab_strip(app)).padding([7, 8]).style(style::panel);
    let Some(tab) = app.tabs.get(app.active) else {
        let start = column![
            label("Open a request from the left, or start a new one.", Tone::Muted),
            soft_button("New request", Some(Message::New)),
        ];
        return column![strip, line(), container(start.spacing(14).align_x(Center)).center(Fill)].into();
    };
    let panes = pane_grid(&app.rows, move |_, pane, _| {
        pane_grid::Content::new(match pane {
            Pane::Request => container(request_editor(app, tab)).padding(Padding::from([0, 12]).bottom(10)),
            _ => container(column![line(), response(tab)]),
        })
    })
    .on_resize(8, |event| Message::Split(event, false));
    column![strip, line(), container(request_bar(app, tab)).padding(12), panes].into()
}

fn tab_strip(app: &App) -> View<'_> {
    let tabs = app.tabs.iter().enumerate().map(|(at, tab)| {
        let id = tab.item.id;
        let (active, hovered) = (at == app.active, app.hover == Some(id));
        let method = tab.item.request.as_ref().map_or("GET", |r| &r.method);
        let name = text(&tab.item.name).wrapping(text::Wrapping::None);
        let name = container(name).max_width(170).clip(true);
        let mut content = row![label(method, Tone::of_method(method)).font(STRONG).size(10.5), name];
        if tab.dirty {
            content = content.push(dot());
        }
        // Reserving the space keeps the other tabs in place while the mouse moves over them.
        content = content.push(if active || hovered {
            let close = button(icon(glyph::CLOSE, Tone::Muted).size(13)).padding(3).style(style::ghost);
            View::from(close.on_press(Message::Close(at)))
        } else {
            space().width(19).into()
        });
        let content = container(content.spacing(7).align_y(Center)).padding(Padding::from([0, 6]).left(10)).height(30);
        mouse_area(content.align_y(Center).style(style::tab(active, hovered)))
            .on_press(Message::Activate(at))
            .on_middle_press(Message::Close(at))
            .on_enter(Message::Hover(Some(id)))
            .on_exit(Message::Hover(None))
            .interaction(mouse::Interaction::Pointer)
            .into()
    });
    let bar = scrollable::Scrollbar::new().width(3).scroller_width(3);
    let tabs = scrollable(row(tabs).push(icon_button(glyph::PLUS, "New request", Message::New)).spacing(4).align_y(Center))
        .id("tabs")
        .direction(scrollable::Direction::Horizontal(bar))
        .style(style::scroll);

    let mut envs = vec![Choice { value: None, label: "No environment".into() }];
    envs.extend(app.envs.iter().enumerate().map(|(at, env)| Choice { value: Some(at), label: env.data.name.clone() }));
    row![
        container(tabs).max_width(app.window.width).width(Fill),
        drop_down(envs, &app.env_index(), Message::UseEnv).width(165),
        icon_button(glyph::LAYERS, "Environments and globals", Message::ShowEnvs),
        icon_button(glyph::SETTINGS, "Settings", Message::ShowSettings),
    ]
    .spacing(6)
    .align_y(Center)
    .into()
}

/// Marks unsaved changes.
fn dot<'a>() -> View<'a> {
    let dot = container(space().width(7).height(7)).style(|theme| {
        let style = container::background(Tone::Orange.color(theme));
        style.border(border::rounded(4))
    });
    dot.into()
}

fn request_bar<'a>(app: &'a App, tab: &'a Tab) -> View<'a> {
    let Some(request) = &tab.item.request else { return space().into() };
    let tone = Tone::of_method(&request.method);
    let mut methods: Vec<String> = METHODS.map(String::from).into();
    if !METHODS.contains(&request.method.as_str()) {
        methods.push(request.method.clone());
    }
    let method = pick_list(methods, Some(request.method.clone()), Message::Method)
        .font(STRONG)
        .width(104)
        .padding([8, 12])
        .style(style::method_select(tone))
        .menu_style(style::options);
    let url = url_editor(app, tab.item.id);
    let mut bar = row![method, rule::vertical(1).style(style::divider), url].height(Shrink).align_y(Center);
    if request.url.raw.contains("{{") {
        bar = bar.push(variables(app, tab, &request.url.raw));
    }
    let send = if tab.running.is_some() {
        main_button("Cancel", Tone::Red, Some(Message::Cancel))
    } else {
        main_button("Send", Tone::Accent, Some(Message::Send))
    };
    let save = soft_button("Save", Some(Message::Save));
    let curl = soft_button("Copy cURL", Some(Message::CopyCurl(tab.item.id)));
    row![
        container(bar).height(Shrink).style(style::field_box),
        send.height(36).padding([9, 20]),
        save.height(36).padding([9, 14]),
        curl.height(36).padding([9, 14]),
    ]
    .spacing(8)
    .into()
}

/// One line that wraps, so a long URL can be seen whole.
fn url_editor(app: &App, id: u64) -> View<'_> {
    const LINE: f32 = 18.0;
    const MAX_LINES: f32 = 6.0;
    let Some(editor) = app.editor(id, Field::Url) else { return space().width(Fill).height(LINE).into() };
    let keys = move |press: text_editor::KeyPress| match press.key.as_ref() {
        Key::Named(Named::Enter) if matches!(press.status, text_editor::Status::Focused { .. }) => {
            Some(text_editor::Binding::Custom(Message::Send))
        }
        // Moves on to the next field.
        Key::Named(Named::Tab) => None,
        _ => undo_keys(id, Field::Url, press),
    };
    let input = text_editor(&editor.content)
        .id("url")
        .placeholder("Enter a URL or paste a cURL command")
        .on_action(move |action| Message::Edit(id, Field::Url, action))
        .key_binding(keys)
        .font(MONO)
        .line_height(iced::Pixels(LINE))
        .padding(0)
        .max_height(LINE * MAX_LINES)
        .wrapping(text::Wrapping::WordOrGlyph)
        .style(style::editor)
        .highlight_with::<Colors>(Paint { syntax: Syntax::Plain, find: String::new(), known: Some(app.known(id)) }, colored);
    let url = app.field(id, Field::Url);
    let peek = responsive(move |size| {
        // Lays the text out like the editor does, to know where each variable is drawn.
        let pieces: Vec<_> = editor::split_variables(url).map(Span::<(), _>::new).collect();
        let drawn = Paragraph::with_spans(iced::advanced::Text {
            content: pieces.as_slice(),
            bounds: size,
            size: style::SIZE.into(),
            line_height: iced::Pixels(LINE).into(),
            font: MONO,
            align_x: text::Alignment::Default,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::WordOrGlyph,
        });
        // A URL that is too long for the box can be scrolled, so the positions would be wrong.
        let fits = drawn.min_bounds().height <= size.height + 1.0;
        let names = editor::split_variables(url).enumerate().skip(1).step_by(2).filter(|_| fits);
        let peeks = names.flat_map(|(at, variable)| {
            let name = variable.trim_matches(['{', '}']).trim();
            drawn.span_bounds(at).into_iter().map(move |place| {
                let area = space().width(place.width).height(place.height);
                let value = card(vec![variable_line(app, id, name).0]);
                pin(tooltip(area, value, tooltip::Position::Bottom)).position(place.position()).into()
            })
        });
        stack(peeks).width(Fill).height(Fill).into()
    });
    container(stack![input, peek]).padding([8, 10]).width(Fill).into()
}

/// Undo and redo, next to the usual keys.
fn undo_keys(id: u64, field: Field, press: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    let focused = matches!(press.status, text_editor::Status::Focused { .. });
    let undo = |forward| Some(text_editor::Binding::Custom(Message::Undo(id, field, forward)));
    match press.key.as_ref() {
        Key::Character("z" | "Z") if focused && press.modifiers.command() => undo(press.modifiers.shift()),
        Key::Character("y") if focused && press.modifiers.command() => undo(true),
        _ => text_editor::Binding::from_key_press(press),
    }
}

/// An icon that lists the variables of the URL; it turns red when one has no value.
fn variables<'a>(app: &'a App, tab: &Tab, url: &'a str) -> View<'a> {
    let (lines, found): (Vec<View>, Vec<bool>) =
        editor::variables(url).map(|name| variable_line(app, tab.item.id, name)).unzip();
    let sign = if found.contains(&false) { icon(glyph::ALERT, Tone::Red) } else { icon(glyph::BRACES, Tone::Orange) };
    tooltip(container(sign).padding([0, 12]), card(lines), tooltip::Position::Bottom).into()
}

/// The name and value of a variable, and whether it has one.
fn variable_line<'a>(app: &'a App, id: u64, name: &'a str) -> (View<'a>, bool) {
    const LONGEST: usize = 300;
    let env = app.env_index().map(|at| app.envs[at].data.values.as_slice()).unwrap_or_default();
    let collection = app.owner(id).map(|at| app.collections[at].data.variable.as_slice()).unwrap_or_default();
    let mut rows = env.iter().chain(collection).chain(&app.globals.values);
    let (value, tone) = match rows.find(|kv| kv.active() && kv.key == name) {
        Some(kv) if kv.is("secret") => ("••••••", Tone::Muted),
        Some(kv) if kv.value.is_empty() => ("empty", Tone::Muted),
        Some(kv) => (kv.value.as_str(), Tone::Muted),
        None if name.starts_with('$') => ("generated when sent", Tone::Muted),
        None => ("no value", Tone::Red),
    };
    let value = match value.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_string(),
    };
    let line = row![text(name).font(MONO), label(value, tone).wrapping(text::Wrapping::WordOrGlyph)].spacing(10);
    (line.into(), tone != Tone::Red)
}

fn card(lines: Vec<View>) -> View {
    container(Column::with_children(lines).spacing(4)).max_width(480).padding(10).style(style::card).into()
}

fn request_editor<'a>(app: &'a App, tab: &'a Tab) -> View<'a> {
    let Some(request) = &tab.item.request else { return space().into() };
    let count = |name: &str, rows: &[Kv]| match rows.iter().filter(|kv| kv.active()).count() {
        0 => name.to_string(),
        count => format!("{name} {count}"),
    };
    let mark = |name: &str, on: bool| if on { format!("{name} •") } else { name.to_string() };
    let titles = vec![
        (Part::Params, count("Params", &request.url.query)),
        (Part::Auth, mark("Auth", request.auth.as_ref().is_some_and(|a| a.kind != "noauth"))),
        (Part::Headers, count("Headers", &request.headers)),
        (Part::Body, mark("Body", request.body.as_ref().is_some_and(|b| b.mode() != "none"))),
        (Part::Scripts, mark("Scripts", tab.item.event.iter().any(|e| !e.script.exec.trim().is_empty()))),
    ];
    let content = match tab.part {
        Part::Params => {
            let mut tables = column![table(app, Table::Query, &request.url.query)].spacing(12);
            if !request.url.variable.is_empty() {
                tables = tables.push(label("Path variables", Tone::Muted));
                tables = tables.push(table(app, Table::Path, &request.url.variable));
            }
            scroll(tables).height(Fill).into()
        }
        Part::Headers => scroll(table(app, Table::Headers, &request.headers)).height(Fill).into(),
        Part::Auth => {
            let parent = app.inherited_auth(tab.item.id).map_or("No auth", |auth| auth_name(&auth.kind));
            scroll(auth_editor(&request.auth, Some(parent), Some(&app.known(tab.item.id)))).height(Fill).into()
        }
        Part::Body => body_editor(app, tab.item.id, request.body.as_ref()),
        Part::Scripts => script_editor(app, tab.item.id, tab.after_script),
    };
    column![sections(titles, tab.part, Message::Part), line(), space().height(10), content].into()
}

fn table<'a>(app: &App, which: Table, rows: &'a [Kv]) -> View<'a> {
    // Path variables come from the URL, so their names cannot be edited and none can be added.
    let fixed = which == Table::Path;
    // Variables may refer to each other freely, so only requests report missing ones.
    let request = app.tabs.get(app.active).filter(|_| !matches!(which, Table::Env | Table::Collection));
    let known = request.map(|tab| app.known(tab.item.id));
    let lines = (0..rows.len() + usize::from(!fixed)).map(|at| table_row(app, which, at, rows.get(at), known.as_ref()));
    Column::with_children(lines).spacing(5).padding(Padding::ZERO.right(10)).into()
}

fn table_row<'a>(app: &App, which: Table, at: usize, kv: Option<&'a Kv>, known: Option<&Known>) -> View<'a> {
    let send = move |cell| Message::Row(which, at, cell);
    let (key, value) = kv.map_or(("", ""), |kv| (&kv.key, &kv.value));
    let (fixed, secret) = (which == Table::Path, kv.is_some_and(|kv| kv.is("secret")));
    let input = |hint: &str, value: &str| value_input(hint, value, known);

    let toggle: View = match kv {
        Some(kv) if !fixed => {
            let toggle = checkbox(!kv.disabled).size(15).style(style::check);
            let toggle = toggle.icon(checkbox::Icon {
                font: iced::Font::with_name("lucide"),
                code_point: glyph::CHECK,
                size: Some(11.into()),
                line_height: text::LineHeight::Relative(1.0),
                shaping: text::Shaping::Basic,
            });
            toggle.on_toggle(move |on| send(Cell::On(on))).into()
        }
        _ => Space::new().width(15).into(),
    };
    let key = input("Key", key).on_input_maybe((!fixed).then_some(move |text| send(Cell::Key(text))));
    let value: View = match kv {
        Some(kv) if kv.is("file") => {
            let name = match kv.files()[..] {
                [] => "Choose files…".to_string(),
                [one] => one.rsplit(['/', '\\']).next().unwrap_or(one).to_string(),
                ref many => format!("{} files", many.len()),
            };
            let id = app.tabs.get(app.active).map_or(0, |tab| tab.item.id);
            let content = row![icon(glyph::FILE, Tone::Muted).size(13), text(name)].spacing(8).align_y(Center);
            button(content).width(Fill).padding([5, 9]).style(style::soft).on_press(Message::Pick(Pick::Part(id, at))).into()
        }
        _ => input("Value", value).secure(secret).on_input(move |text| send(Cell::Value(text))).into(),
    };
    let mut line = row![toggle, key, value].spacing(8).align_y(Center);
    if which == Table::FormData {
        let kinds = [(false, "Text"), (true, "File")].map(|(value, label)| Choice { value, label: label.into() });
        let is_file = kv.is_some_and(|kv| kv.is("file"));
        line = line.push(drop_down(kinds.into(), &is_file, move |file| send(Cell::File(file))).width(76));
    }
    let blank = || -> View { Space::new().width(27).into() };
    if matches!(which, Table::Env | Table::Collection) {
        let lock = icon(glyph::LOCK, if secret { Tone::Accent } else { Tone::Muted }).size(14);
        let lock = button(lock).padding(6).style(style::ghost).on_press(send(Cell::Secret));
        let hint = if secret { "Show the value" } else { "Hide the value" };
        let hint = container(text(hint).size(SMALL)).padding([4, 8]).style(style::card);
        line = line.push(if kv.is_some() { tooltip(lock, hint, tooltip::Position::Left).into() } else { blank() });
    }
    if !fixed {
        let remove = button(icon(glyph::CLOSE, Tone::Muted).size(14)).padding(6).style(style::ghost);
        line = line.push(if kv.is_some() { remove.on_press(send(Cell::Remove)).into() } else { blank() });
    }
    line.into()
}

/// A one-line field that shows its color when it contains variables.
fn value_input<'a>(hint: &str, value: &str, known: Option<&Known>) -> text_input::TextInput<'a, Message> {
    let tone = editor::variable_tone(value, known.map(|known| &**known));
    text_input(hint, value).font(MONO).size(12.5).padding([6, 9]).style(style::tinted_input(tone))
}

fn auth_name(kind: &str) -> &str {
    AUTH_KINDS.iter().find(|(k, _)| *k == kind).map_or(kind, |(_, name)| name)
}

/// `parent` names the auth of the parent; without it there is nothing to inherit from.
fn auth_editor<'a>(auth: &'a Option<Auth>, parent: Option<&str>, known: Option<&Known>) -> View<'a> {
    let none = parent.map_or("No auth".to_string(), |parent| format!("Same as parent ({parent})"));
    let mut kinds = vec![Choice { value: None, label: none }];
    // "Same as parent" and "No auth" mean the same for a collection.
    let supported = AUTH_KINDS.iter().skip(usize::from(parent.is_none()));
    kinds.extend(supported.map(|(kind, name)| Choice { value: Some(*kind), label: name.to_string() }));
    let current = auth.as_ref().map(|auth| AUTH_KINDS.iter().find(|(k, _)| *k == auth.kind).map_or("", |(k, _)| k));
    let kinds = drop_down(kinds, &current, Message::AuthKind).placeholder("Not supported").width(300);
    let field = |name: &'static str, content: View<'a>| {
        row![label(name, Tone::Muted).width(110), content].spacing(8).align_y(Center)
    };
    let mut form = column![field("Type", kinds.into())].spacing(8);
    let Some(auth) = auth else { return form.into() };
    let inputs: &[(&'static str, &'static str)] = match auth.kind.as_str() {
        "bearer" => &[("token", "Token")],
        "basic" => &[("username", "Username"), ("password", "Password")],
        "apikey" => &[("key", "Key"), ("value", "Value")],
        "oauth2" => &[("accessToken", "Access token")],
        "noauth" => &[],
        other => {
            let warning = format!("\"{other}\" was imported and is kept in the file, but this app cannot send it.");
            form = form.push(label(warning, Tone::Orange));
            &[]
        }
    };
    for (key, name) in inputs {
        let input = value_input("", &auth.get(key), known);
        let input = input.secure(*key == "password").on_input(|text| Message::AuthField(key, text));
        form = form.push(field(name, input.width(420).into()));
    }
    if auth.kind == "apikey" {
        let query = auth.get("in") == "query";
        let place = |name, selected, value: &str| segment(name, selected, Message::AuthField("in", value.into()));
        let places = row![place("Header", !query, "header"), place("Query", query, "query")].spacing(4);
        form = form.push(field("Add to", places.into()));
    }
    form.into()
}

fn body_editor<'a>(app: &'a App, id: u64, body: Option<&'a Body>) -> View<'a> {
    let mode = body.map_or("none", Body::mode);
    let modes = BODY_MODES.map(|(value, name)| segment(name, value == mode, Message::BodyMode(value)).into());
    let mut bar = row(modes).spacing(2).align_y(Center);
    let Some(body) = body else { return bar.into() };
    let content = match mode {
        "raw" => {
            let languages = choices(&LANGUAGES);
            let current = LANGUAGES.iter().find(|(value, _)| *value == body.language()).map_or("text", |(value, _)| value);
            bar = bar.push(space::horizontal()).push(drop_down(languages, &current, Message::Language));
            let is_json = current == "json";
            bar = bar.spacing(6).push(soft_button("Format", is_json.then_some(Message::Format)));
            let syntax = if is_json { Syntax::Json } else { Syntax::Plain };
            code(app, id, Field::Body, syntax, "")
        }
        "urlencoded" => scroll(table(app, Table::UrlEncoded, &body.urlencoded)).height(Fill).into(),
        "formdata" => scroll(table(app, Table::FormData, &body.formdata)).height(Fill).into(),
        "file" => {
            let name = body.file.as_ref().map_or("", |file| &file.src);
            let choose = soft_button("Choose file", Some(Message::Pick(Pick::Body(id))));
            row![choose, label(name, Tone::Muted)].spacing(10).align_y(Center).into()
        }
        "graphql" => {
            let query = code(app, id, Field::Query, Syntax::JavaScript, "query { … }");
            row![query, code(app, id, Field::Variables, Syntax::Json, "Variables as JSON")].spacing(8).into()
        }
        _ => space().into(),
    };
    column![bar, content].spacing(10).into()
}

fn script_editor(app: &App, id: u64, after: bool) -> View<'_> {
    let (field, hint) = if after {
        (Field::After, "pm.test(\"Status is 200\", () => {\n    pm.response.to.have.status(200);\n});")
    } else {
        (Field::Before, "pm.environment.set(\"time\", Date.now());")
    };
    let choice = row![
        segment("Before request", !after, Message::AfterScript(false)),
        segment("After response (tests)", after, Message::AfterScript(true)),
    ];
    column![choice.spacing(2), code(app, id, field, Syntax::JavaScript, hint)].spacing(10).into()
}

fn code<'a>(app: &'a App, id: u64, field: Field, syntax: Syntax, hint: &'a str) -> View<'a> {
    let Some(editor) = app.editor(id, field) else { return space().height(Fill).into() };
    let keys = move |press: text_editor::KeyPress| {
        let focused = matches!(press.status, text_editor::Status::Focused { .. });
        let command = press.modifiers.command();
        let edit = |edit| Some(text_editor::Binding::Custom(Message::Edit(id, field, text_editor::Action::Edit(edit))));
        match press.key.as_ref() {
            // Sends the request instead of adding a line.
            Key::Named(Named::Enter) if command => None,
            Key::Named(Named::Tab) if focused && press.modifiers.shift() => edit(text_editor::Edit::Unindent),
            Key::Named(Named::Tab) if focused => edit(text_editor::Edit::Indent),
            _ => undo_keys(id, field, press),
        }
    };
    let editor = text_editor(&editor.content).placeholder(hint).key_binding(keys);
    // Scripts are not templates, so only the body reports missing variables.
    let known = matches!(field, Field::Body | Field::Query | Field::Variables).then(|| app.known(id));
    let paint = Paint { syntax, find: String::new(), known };
    editor_box(editor.on_action(move |action| Message::Edit(id, field, action)), paint)
}

fn editor_box<'a>(
    editor: text_editor::TextEditor<'a, iced::advanced::text::highlighter::PlainText, Message>,
    paint: Paint,
) -> View<'a> {
    // Nothing scrolls sideways, so words longer than a line, like tokens, must break too.
    let editor = editor.wrapping(text::Wrapping::WordOrGlyph);
    let editor = editor.font(MONO).size(12.5).padding(0).height(Fill).style(style::editor);
    // The editor also draws lines that only half fit, but never clears what is outside its own area.
    // Only the upper layers of a stack are really clipped, and only when they are larger than it.
    let text = container(editor.highlight_with::<Colors>(paint, colored)).padding(Padding::ZERO.bottom(-1.0));
    let clipped = stack![space().width(Fill).height(Fill), text].clip(true);
    container(clipped).padding(10).style(style::editor_box).into()
}

fn colored(tone: &Tone, theme: &iced::Theme) -> iced::advanced::text::highlighter::Format<iced::Font> {
    iced::advanced::text::highlighter::Format { color: Some(tone.color(theme)), font: None }
}

// ---- response ----

fn response(tab: &Tab) -> View<'_> {
    if let Some(running) = &tab.running {
        return hint(format!("Sending… {} s", running.started.elapsed().as_secs()));
    }
    let Some((outcome, view)) = &tab.result else {
        let keys = if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" };
        return hint(format!("Send the request to see the response ({keys})"));
    };
    let headers = outcome.response.as_ref().map_or(0, |r| r.headers.len());
    let (passed, tests) = (outcome.tests.iter().filter(|t| t.passed).count(), outcome.tests.len());
    let numbered = |name: &str, count| if count > 0 { format!("{name} {count}") } else { name.to_string() };
    let titles = vec![
        (Reply::Body, "Response".to_string()),
        (Reply::Headers, numbered("Headers", headers)),
        (Reply::Tests, if tests > 0 { format!("Tests {passed}/{tests}") } else { "Tests".into() }),
        (Reply::Console, numbered("Console", outcome.logs.len())),
    ];
    let mut bar = row![sections(titles, tab.reply, Message::Reply), space::horizontal()].spacing(8).align_y(Center);
    if passed < tests {
        bar = bar.push(chip(format!("{} failed", tests - passed), Tone::Red));
    }
    if let Ok(r) = &outcome.response {
        bar = bar.push(chip(format!("{} {}", r.status, r.reason), Tone::of_status(r.status)));
        bar = bar.push(label(format!("{} ms", r.time.as_millis()), Tone::Muted).size(SMALL));
        bar = bar.push(label(size_text(r.body.len()), Tone::Muted).size(SMALL));
    }
    let content = match (tab.reply, &outcome.response) {
        (Reply::Body, Err(error)) => {
            let title = row![icon(glyph::ALERT, Tone::Red), text("The request was not completed").font(STRONG)];
            column![title.spacing(8).align_y(Center), label(error, Tone::Muted)].spacing(8).padding(14).into()
        }
        (Reply::Body, Ok(r)) if r.body.is_empty() => hint("The response has no body.".into()),
        (Reply::Body, Ok(r)) => body_viewer(tab.item.id, view, r),
        (Reply::Headers, response) => header_list(response.as_ref().ok()),
        (Reply::Tests, _) => test_list(outcome),
        (Reply::Console, _) if outcome.logs.is_empty() => hint("console.log output from scripts appears here.".into()),
        (Reply::Console, _) => {
            let lines = outcome.logs.iter().map(|line| text(line).font(MONO).size(12.5).into());
            scroll(Column::with_children(lines).spacing(4).padding(14).width(Fill)).height(Fill).into()
        }
    };
    column![container(bar).padding(Padding::from([4, 12]).bottom(0)), line(), content].into()
}

fn body_viewer<'a>(id: u64, view: &'a BodyView, response: &Response) -> View<'a> {
    let save = icon_button(glyph::DOWNLOAD, "Save to a file", Message::Pick(Pick::SaveResponse(id)));
    if view.binary {
        let info = format!("Binary data, {}. Save it to a file to open it.", size_text(response.body.len()));
        return container(row![label(info, Tone::Muted), save].spacing(8).align_y(Center)).center(Fill).into();
    }
    let mut bar = row![].spacing(6).align_y(Center);
    if view.is_json() {
        bar = bar.push(segment("Pretty", !view.raw, Message::Raw(false)));
        bar = bar.push(segment("Raw", view.raw, Message::Raw(true)));
    }
    let find = row![
        icon(glyph::SEARCH, Tone::Muted).size(13),
        text_input("Find", &view.find)
            .id("find")
            .on_input(Message::Find)
            .on_submit(Message::FindNext)
            .padding([5, 0])
            .style(style::bare_input),
        label(view.match_count(), Tone::Muted).size(SMALL),
    ];
    let find = container(find.spacing(8).align_y(Center)).width(260).padding([0, 10]).style(style::field_box);
    bar = bar.push(find).push(space::horizontal());
    if view.page_count() > 1 {
        let turn = |glyph, page: Option<usize>| {
            let button = button(icon(glyph, Tone::Muted)).padding(6).style(style::ghost);
            button.on_press_maybe(page.map(Message::Page))
        };
        let lines = view.page_lines();
        let info = format!("Lines {}–{} of {}", lines.start + 1, lines.end, view.total_lines());
        bar = bar.push(turn(glyph::LEFT, view.page.checked_sub(1)));
        bar = bar.push(label(info, Tone::Muted).size(SMALL));
        bar = bar.push(turn(glyph::RIGHT, Some(view.page + 1).filter(|page| *page < view.page_count())));
    }
    bar = bar.push(icon_button(glyph::COPY, "Copy the whole response", Message::CopyResponse)).push(save);
    let syntax = if view.is_json() { Syntax::Json } else { Syntax::Plain };
    let page: View = match &view.content {
        Some(content) => {
            let paint = Paint { syntax, find: view.find.clone(), known: None };
            editor_box(text_editor(content).on_action(Message::Select), paint)
        }
        None => space().height(Fill).into(),
    };
    column![bar, page].spacing(8).padding(Padding::from([8, 12]).bottom(12)).into()
}

fn header_list(response: Option<&Response>) -> View<'_> {
    let lines = response.into_iter().flat_map(|r| &r.headers).map(|(name, value)| {
        let value = label(value, Tone::Muted).font(MONO).size(12.5).width(Fill).wrapping(text::Wrapping::WordOrGlyph);
        row![text(name).font(STRONG).width(230), value].spacing(16).into()
    });
    scroll(Column::with_children(lines).spacing(8).padding(14)).height(Fill).into()
}

fn test_list(outcome: &Outcome) -> View<'_> {
    if outcome.tests.is_empty() {
        return hint("No tests ran. Add them under Scripts → After response.".into());
    }
    let lines = outcome.tests.iter().map(|test| {
        let (name, tone) = if test.passed { ("PASS", Tone::Green) } else { ("FAIL", Tone::Red) };
        let mut details = column![text(&test.name)].spacing(3).width(Fill);
        if let Some(error) = &test.error {
            details = details.push(label(error, Tone::Muted).size(12));
        }
        row![chip(name.into(), tone), details].spacing(10).into()
    });
    scroll(Column::with_children(lines).spacing(10).padding(14)).height(Fill).into()
}

fn size_text(bytes: usize) -> String {
    match bytes {
        ..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

// ---- dialogs ----

fn modal<'a>(content: impl Into<View<'a>>) -> View<'a> {
    let card = opaque(container(content).padding(20).style(style::card));
    let backdrop = container(card).center(Fill).style(style::backdrop);
    opaque(mouse_area(backdrop).on_press(Message::Dismiss))
}

/// Cancel and the main button, on the right.
fn actions<'a>(name: &'a str, tone: Tone, enabled: bool) -> iced::widget::Row<'a, Message> {
    let confirm = main_button(name, tone, enabled.then_some(Message::Confirm));
    row![space::horizontal(), soft_button("Cancel", Some(Message::Dismiss)).padding([6, 14]), confirm].spacing(8)
}

fn title<'a>(content: impl text::IntoFragment<'a>) -> text::Text<'a> {
    text(content).size(16).font(STRONG)
}

fn name_input(name: &str) -> text_input::TextInput<'_, Message> {
    text_input("Name", name).id("name").padding([8, 10]).style(style::input).on_input(Message::Name)
}

fn dialog_view<'a>(app: &'a App, dialog: &'a Dialog) -> View<'a> {
    match dialog {
        Dialog::Rename { name, .. } => {
            let input = name_input(name).on_submit(Message::Confirm);
            let actions = actions("Rename", Tone::Accent, !name.trim().is_empty());
            column![title("Rename"), input, actions].spacing(16).width(380).into()
        }
        Dialog::Delete { name, .. } => {
            let warning = label("This also deletes everything inside it and cannot be undone.", Tone::Muted);
            column![title(format!("Delete \"{name}\"?")), warning, actions("Delete", Tone::Red, true)].spacing(16).width(400).into()
        }
        Dialog::CloseTab(id) => {
            let name = app.tabs.iter().find(|tab| tab.item.id == *id).map_or("", |tab| &tab.item.name);
            let discard = soft_button("Discard", Some(Message::Discard)).padding([6, 14]);
            let actions = row![discard, actions("Save", Tone::Accent, true)];
            column![title(format!("Save changes to \"{name}\"?")), actions].spacing(18).width(400).into()
        }
        Dialog::SaveAs { name, into, .. } => {
            let mut places = vec![];
            for doc in &app.collections {
                places.push((doc.data.id, doc.data.info.name.clone()));
                list_folders(&doc.data.item, 1, &mut places);
            }
            let mut places: Vec<_> = places.into_iter().map(|(id, label)| Choice { value: Some(id), label }).collect();
            places.push(Choice { value: None, label: "New collection".into() });
            let place = drop_down(places, into, Message::SaveInto).width(Fill).padding([8, 10]);
            let actions = actions("Save", Tone::Accent, !name.trim().is_empty());
            let input = name_input(name).on_submit(Message::Confirm);
            column![title("Save request"), input, place, actions].spacing(14).width(400).into()
        }
        Dialog::Node(draft) => node_dialog(app, draft),
        Dialog::Curl { text, error } => {
            let input = container(code(app, 0, Field::Curl, Syntax::Plain, "curl https://…")).height(220);
            let actions = actions("Import", Tone::Accent, !text.trim().is_empty());
            column![title("Import cURL"), input, label(error, Tone::Red), actions].spacing(12).width(600).into()
        }
        Dialog::Envs { at, confirm_delete } => env_dialog(app, *at, *confirm_delete),
        Dialog::Migrate { places, account, key } => migrate_dialog(app, places, *account, key),
        Dialog::Settings => settings_dialog(app),
    }
}

fn node_dialog<'a>(app: &'a App, draft: &'a NodeDraft) -> View<'a> {
    let mut titles = vec![(NodePart::Auth, "Auth".to_string()), (NodePart::Scripts, "Scripts".into())];
    if draft.variable.is_some() {
        titles.insert(0, (NodePart::Variables, "Variables".into()));
    }
    let content = match (draft.part, &draft.variable) {
        (NodePart::Variables, Some(rows)) => scroll(table(app, Table::Collection, rows)).into(),
        (NodePart::Scripts, _) => script_editor(app, draft.id, draft.after_script),
        (_, variable) => {
            let parent = || app.inherited_auth(draft.id).map_or("No auth", |auth| auth_name(&auth.kind));
            auth_editor(&draft.auth, variable.is_none().then(parent), None)
        }
    };
    let sections = sections(titles, draft.part, Message::NodePart);
    let content = container(content).height(340);
    column![title(&draft.name), column![sections, line()], content, actions("Save", Tone::Accent, true)].spacing(12).width(720).into()
}

fn env_dialog(app: &App, at: Option<usize>, confirm_delete: bool) -> View<'_> {
    let entry = |name, value: Option<usize>| -> View {
        let button = button(text(name).wrapping(text::Wrapping::None)).width(Fill).padding([6, 10]);
        button.style(style::choice(value == at)).on_press(Message::EnvAt(value)).into()
    };
    let mut names = column![entry("Globals", None)].spacing(2);
    names = names.extend(app.envs.iter().enumerate().map(|(at, env)| entry(&env.data.name, Some(at))));
    let add = soft_button("New environment", Some(Message::AddEnv)).width(Fill);
    let left = column![scroll(names).height(Fill), add].spacing(8).width(180);

    let env = at.and_then(|at| app.envs.get(at));
    let mut right = column![].spacing(12);
    if let (Some(env), Some(at)) = (env, at) {
        let delete = if confirm_delete { "Click again to delete" } else { "Delete" };
        let export = soft_button("Export", Some(Message::Pick(Pick::ExportEnv(at)))).padding([8, 12]);
        let delete = button(label(delete, Tone::Red)).padding([8, 12]).style(style::ghost).on_press(Message::DeleteEnv);
        right = right.push(row![name_input(&env.data.name), export, delete].spacing(8));
    }
    right = right.push(scroll(table(app, Table::Env, env.map_or(&app.globals.values, |env| &env.data.values))).height(Fill));
    let body = row![left, rule::vertical(1).style(style::divider), right].spacing(14).height(400);
    column![title("Variables"), body, done()].spacing(16).width(840).into()
}

fn done<'a>() -> View<'a> {
    row![space::horizontal(), main_button("Done", Tone::Accent, Some(Message::Dismiss))].into()
}

fn migrate_dialog<'a>(app: &App, places: &[std::path::PathBuf], account: bool, key: &str) -> View<'a> {
    let asked = app.settings.offer_import && !places.is_empty();
    let heading = title(if asked { "Postman was found. Import your collections?" } else { "Import from Postman" });
    if app.migration.is_some() {
        return column![heading, label("Importing…", Tone::Muted)].spacing(14).width(480).into();
    }
    let option = |name: &'static str, info: String, value: bool| {
        let content = column![text(name).font(STRONG), label(info, Tone::Muted).size(12)].spacing(4);
        let area = container(content).padding(12).width(Fill).style(style::line(value == account, false, value == account));
        mouse_area(area).on_press(Message::FromAccount(value)).interaction(mouse::Interaction::Pointer)
    };
    let mut options = column![].spacing(8);
    if !places.is_empty() {
        let paths: Vec<String> = places.iter().map(|place| place.display().to_string()).collect();
        let info = "Copies collections, environments and their saved tokens. Postman is not changed and nothing is sent.";
        options = options.push(option("From this computer", format!("{info}\n{}", paths.join("\n")), false));
    }
    let info = "Gets everything in your account, also what is not stored here. Create an API key in Postman under \
                Settings → API keys. It is used once and not saved.";
    options = options.push(option("From my Postman account", info.into(), true));
    if account {
        let input = text_input("API key", key).secure(true).padding([8, 10]).style(style::input);
        options = options.push(input.on_input(Message::ApiKey).on_submit(Message::Confirm));
    }
    let mut buttons = row![];
    if app.settings.offer_import {
        let never = button(label("Do not ask again", Tone::Muted)).padding([6, 10]).style(style::ghost);
        buttons = buttons.push(never.on_press(Message::NeverImport));
    }
    buttons = buttons.push(actions("Import", Tone::Accent, !account || !key.trim().is_empty()));
    column![heading, options, buttons].spacing(16).width(480).into()
}

fn settings_dialog(app: &App) -> View<'_> {
    let settings = &app.settings;
    let line = |name, control: View<'static>| row![text(name), space::horizontal(), control].height(32).align_y(Center);
    let toggle = |on, message: fn(bool) -> Message| -> View<'static> {
        iced::widget::toggler(on).size(18).on_toggle(message).into()
    };
    let looks = [(Appearance::System, "System"), (Appearance::Light, "Light"), (Appearance::Dark, "Dark")];
    let looks = looks.map(|(value, label)| Choice { value, label: label.into() }).into();
    let timeout = text_input("0", &settings.timeout.to_string()).width(70).padding([5, 9]).style(style::input);
    let place = format!("Your data is stored in {}", app.dir.display());
    column![
        title("Settings"),
        column![
            line("Appearance", drop_down(looks, &settings.appearance, Message::Appearance).width(110).into()),
            line("Verify TLS certificates", toggle(settings.verify_tls, Message::VerifyTls)),
            line("Follow redirects", toggle(settings.follow_redirects, Message::FollowRedirects)),
            line("Timeout in seconds (0 waits forever)", timeout.on_input(Message::Timeout).into()),
            line("Cookies", soft_button("Clear", Some(Message::ClearCookies)).into()),
        ]
        .spacing(6),
        label(place, Tone::Muted).size(SMALL),
        done(),
    ]
    .spacing(16)
    .width(440)
    .into()
}
