//! Colors, fonts and widget styles.
use iced::border::Radius;
use iced::font::Weight;
use iced::theme::{Mode, Palette};
use iced::widget::{Text, button, checkbox, container, pick_list, rule, scrollable, text, text_editor, text_input};
use iced::{Background, Border, Color, Font, Shadow, Theme, color, overlay::menu};

pub const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/inter-regular.ttf"),
    include_bytes!("../assets/inter-semibold.ttf"),
    include_bytes!("../assets/mono.ttf"),
    include_bytes!("../assets/icons.ttf"),
];
pub const REGULAR: Font = Font::with_name("Inter");
pub const STRONG: Font = Font { weight: Weight::Semibold, ..Font::with_name("Inter SemiBold") };
pub const MONO: Font = Font::with_name("JetBrains Mono");

pub const SIZE: f32 = 13.0;
pub const SMALL: f32 = 11.5;
const ROUND: f32 = 7.0;

/// Characters of the icon font.
pub mod glyph {
    pub const CLOSE: char = '\u{e1b2}';
    pub const PLUS: char = '\u{e13d}';
    pub const SEARCH: char = '\u{e151}';
    pub const SETTINGS: char = '\u{e154}';
    pub const COPY: char = '\u{e09e}';
    pub const FOLDER: char = '\u{e0d7}';
    pub const FOLDER_OPEN: char = '\u{e247}';
    pub const RIGHT: char = '\u{e06f}';
    pub const LEFT: char = '\u{e06e}';
    pub const DOWN: char = '\u{e06d}';
    pub const LOCK: char = '\u{e10b}';
    pub const LAYERS: char = '\u{e529}';
    pub const BRACES: char = '\u{e36a}';
    pub const DOWNLOAD: char = '\u{e0b2}';
    pub const CHECK: char = '\u{e06c}';
    pub const MORE: char = '\u{e0b6}';
    pub const FILE: char = '\u{e0c0}';
    pub const ALERT: char = '\u{e077}';
}

/// One color per role; the dark and light versions are below.
pub struct Look {
    background: Color,
    panel: Color,
    field: Color,
    hover: Color,
    border: Color,
    text: Color,
    muted: Color,
    accent: Color,
    green: Color,
    orange: Color,
    red: Color,
    blue: Color,
    purple: Color,
    found: Color,
}

const DARK: Look = Look {
    background: color!(0x15171c),
    panel: color!(0x1a1d23),
    field: color!(0x20242c),
    hover: color!(0x2a2f39),
    border: color!(0x2c313b),
    text: color!(0xe3e6ec),
    muted: color!(0x8b93a3),
    accent: color!(0x4f7df0),
    green: color!(0x5fc98f),
    orange: color!(0xe8a55c),
    red: color!(0xf0716f),
    blue: color!(0x74a8f7),
    purple: color!(0xb794f4),
    found: color!(0xffe04a),
};

const LIGHT: Look = Look {
    background: color!(0xffffff),
    panel: color!(0xf6f7f9),
    field: color!(0xf1f3f6),
    hover: color!(0xe6e9ee),
    border: color!(0xdfe3e9),
    text: color!(0x1c2029),
    muted: color!(0x667085),
    accent: color!(0x3366e6),
    green: color!(0x14804a),
    orange: color!(0xb35c00),
    red: color!(0xcf3434),
    blue: color!(0x1f5fc9),
    purple: color!(0x7a3fd1),
    found: color!(0xd6007a),
};

fn look(theme: &Theme) -> &'static Look {
    if theme.extended_palette().is_dark { &DARK } else { &LIGHT }
}

pub fn theme(mode: Mode) -> Theme {
    let (name, look) = if mode == Mode::Light { ("Light", LIGHT) } else { ("Dark", DARK) };
    let palette = Palette {
        background: look.background,
        text: look.text,
        primary: look.accent,
        success: look.green,
        warning: look.orange,
        danger: look.red,
    };
    Theme::custom(name, palette)
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Muted,
    Accent,
    Green,
    Orange,
    Red,
    Blue,
    Purple,
    /// A search result.
    Match,
}

impl Tone {
    pub fn color(self, theme: &Theme) -> Color {
        let look = look(theme);
        match self {
            Tone::Muted => look.muted,
            Tone::Accent => look.accent,
            Tone::Green => look.green,
            Tone::Orange => look.orange,
            Tone::Red => look.red,
            Tone::Blue => look.blue,
            Tone::Purple => look.purple,
            Tone::Match => look.found,
        }
    }

    pub fn of_method(method: &str) -> Self {
        match method {
            "GET" => Tone::Green,
            "POST" => Tone::Orange,
            "PUT" => Tone::Blue,
            "PATCH" => Tone::Purple,
            "DELETE" => Tone::Red,
            _ => Tone::Muted,
        }
    }

    pub fn of_status(status: u16) -> Self {
        match status {
            ..300 => Tone::Green,
            300..400 => Tone::Blue,
            400..500 => Tone::Orange,
            _ => Tone::Red,
        }
    }
}

// ---- text ----

pub fn label<'a>(content: impl text::IntoFragment<'a>, tone: Tone) -> Text<'a> {
    text(content).style(move |theme| text::Style { color: Some(tone.color(theme)) })
}

pub fn icon<'a>(symbol: char, tone: Tone) -> Text<'a> {
    label(symbol.to_string(), tone).font(Font::with_name("lucide")).size(15).line_height(1.0)
}

// ---- boxes ----

fn border(color: Color, width: f32, radius: impl Into<Radius>) -> Border {
    Border { color, width, radius: radius.into() }
}

fn boxed(background: Color, border: Border) -> container::Style {
    container::Style { background: Some(background.into()), border, ..container::Style::default() }
}

pub fn window(theme: &Theme) -> container::Style {
    boxed(look(theme).background, Border::default())
}

pub fn panel(theme: &Theme) -> container::Style {
    boxed(look(theme).panel, Border::default())
}

pub fn field_box(theme: &Theme) -> container::Style {
    let look = look(theme);
    boxed(look.field, border(look.border, 1.0, ROUND))
}

/// Menus, dialogs and hints that float above the window. They have no shadow, because the software
/// renderer paints shadows again outside the area it refreshes, which slowly darkens the window.
pub fn card(theme: &Theme) -> container::Style {
    let look = look(theme);
    let edge = border(look.muted.scale_alpha(0.35), 1.0, 10);
    container::Style { text_color: Some(look.text), ..boxed(look.panel, edge) }
}

pub fn backdrop(_: &Theme) -> container::Style {
    boxed(Color::BLACK.scale_alpha(0.45), Border::default())
}

/// A small tinted label such as "200 OK".
pub fn chip(tone: Tone) -> impl Fn(&Theme) -> container::Style {
    move |theme| boxed(tone.color(theme).scale_alpha(0.15), border(Color::TRANSPARENT, 0.0, 5))
}

/// A request tab or a line in the sidebar.
pub fn line(selected: bool, hovered: bool, target: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let look = look(theme);
        let background = match (selected, hovered) {
            (true, _) => look.accent.scale_alpha(0.18),
            (_, true) => look.hover,
            _ => Color::TRANSPARENT,
        };
        boxed(background, border(look.accent, if target { 1.5 } else { 0.0 }, 6))
    }
}

pub fn tab(active: bool, hovered: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme| {
        let look = look(theme);
        let (background, edge) = match (active, hovered) {
            (true, _) => (look.background, look.border),
            (_, true) => (look.hover, Color::TRANSPARENT),
            _ => (Color::TRANSPARENT, Color::TRANSPARENT),
        };
        boxed(background, border(edge, 1.0, ROUND))
    }
}

pub fn divider(theme: &Theme) -> rule::Style {
    rule::Style { color: look(theme).border, ..rule::default(theme) }
}

/// The underline of a selected section.
pub fn underline(active: bool) -> impl Fn(&Theme) -> container::Style {
    move |theme| boxed(if active { look(theme).accent } else { Color::TRANSPARENT }, Border::default())
}

// ---- buttons ----

fn pressed(background: Color, text_color: Color, status: button::Status) -> button::Style {
    let fade = if status == button::Status::Disabled { 0.45 } else { 1.0 };
    button::Style {
        background: Some(background.scale_alpha(fade).into()),
        text_color: text_color.scale_alpha(fade),
        border: border(Color::TRANSPARENT, 0.0, ROUND),
        ..button::Style::default()
    }
}

fn is_hovered(status: button::Status) -> bool {
    matches!(status, button::Status::Hovered | button::Status::Pressed)
}

/// No background until hovered.
pub fn ghost(theme: &Theme, status: button::Status) -> button::Style {
    let look = look(theme);
    pressed(if is_hovered(status) { look.hover } else { Color::TRANSPARENT }, look.text, status)
}

pub fn soft(theme: &Theme, status: button::Status) -> button::Style {
    let look = look(theme);
    let style = pressed(if is_hovered(status) { look.hover } else { look.field }, look.text, status);
    button::Style { border: border(look.border, 1.0, ROUND), ..style }
}

/// The main action, in the given color.
pub fn solid(tone: Tone) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        // Status colors are too bright to put white text on.
        let color = if tone == Tone::Red { color!(0xc93c3c) } else { tone.color(theme) };
        pressed(if is_hovered(status) { color.scale_alpha(0.88) } else { color }, Color::WHITE, status)
    }
}

/// One option in a group where exactly one is selected.
pub fn choice(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let look = look(theme);
        match selected {
            true => pressed(look.hover, look.text, status),
            false => button::Style { text_color: look.muted, ..ghost(theme, status) },
        }
    }
}

/// A section title; the line below it shows the selection.
pub fn section(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let look = look(theme);
        let bright = selected || is_hovered(status);
        pressed(Color::TRANSPARENT, if bright { look.text } else { look.muted }, status)
    }
}

// ---- inputs ----

pub fn input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let look = look(theme);
    let focused = matches!(status, text_input::Status::Focused { .. });
    text_input::Style {
        background: look.field.into(),
        border: border(if focused { look.accent } else { look.border }, 1.0, ROUND),
        icon: look.muted,
        placeholder: look.muted.scale_alpha(0.7),
        value: if status == text_input::Status::Disabled { look.muted } else { look.text },
        selection: look.accent.scale_alpha(0.35),
    }
}

/// An input whose text has its own color, unless `tone` is empty.
pub fn tinted_input(tone: Option<Tone>) -> impl Fn(&Theme, text_input::Status) -> text_input::Style {
    move |theme, status| {
        let style = input(theme, status);
        text_input::Style { value: tone.map_or(style.value, |tone| tone.color(theme)), ..style }
    }
}

/// An input inside a box that already has a border.
pub fn bare_input(theme: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style { background: Color::TRANSPARENT.into(), border: Border::default(), ..input(theme, status) }
}

pub fn editor_box(theme: &Theme) -> container::Style {
    let look = look(theme);
    boxed(look.panel, border(look.border, 1.0, ROUND))
}

pub fn editor(theme: &Theme, _: text_editor::Status) -> text_editor::Style {
    let look = look(theme);
    text_editor::Style {
        background: Color::TRANSPARENT.into(),
        border: Border::default(),
        placeholder: look.muted.scale_alpha(0.7),
        value: look.text,
        selection: look.accent.scale_alpha(0.35),
    }
}

pub fn check(theme: &Theme, status: checkbox::Status) -> checkbox::Style {
    let look = look(theme);
    let (checkbox::Status::Active { is_checked }
    | checkbox::Status::Hovered { is_checked }
    | checkbox::Status::Disabled { is_checked }) = status;
    let fill = if is_checked { look.accent } else { look.field };
    checkbox::Style {
        background: fill.into(),
        icon_color: Color::WHITE,
        border: border(if is_checked { look.accent } else { look.border }, 1.0, 4),
        text_color: Some(look.text),
    }
}

pub fn select(theme: &Theme, status: pick_list::Status) -> pick_list::Style {
    let look = look(theme);
    pick_list::Style {
        text_color: look.text,
        placeholder_color: look.muted,
        handle_color: look.muted,
        background: if status == pick_list::Status::Hovered { look.hover } else { look.field }.into(),
        border: border(look.border, 1.0, ROUND),
    }
}

pub fn method_select(tone: Tone) -> impl Fn(&Theme, pick_list::Status) -> pick_list::Style {
    move |theme, status| pick_list::Style {
        text_color: tone.color(theme),
        background: Color::TRANSPARENT.into(),
        border: Border::default(),
        ..select(theme, status)
    }
}

pub fn options(theme: &Theme) -> menu::Style {
    let look = look(theme);
    menu::Style {
        background: look.panel.into(),
        border: border(look.muted.scale_alpha(0.35), 1.0, ROUND),
        text_color: look.text,
        selected_text_color: look.text,
        selected_background: look.hover.into(),
        shadow: Shadow::default(),
    }
}

/// A thin bar without a track.
pub fn scroll(theme: &Theme, status: scrollable::Status) -> scrollable::Style {
    let look = look(theme);
    let busy = !matches!(status, scrollable::Status::Active { .. });
    let color = look.muted.scale_alpha(if busy { 0.6 } else { 0.3 });
    let scroller = scrollable::Scroller { background: color.into(), border: border(Color::TRANSPARENT, 0.0, 4) };
    let rail = scrollable::Rail { background: None::<Background>, border: Border::default(), scroller };
    scrollable::Style {
        container: container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        ..scrollable::default(theme, status)
    }
}
