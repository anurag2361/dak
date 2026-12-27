#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod editor;
mod http;
mod indexeddb;
mod migrate;
mod model;
mod script;
mod store;
mod style;
mod view;

fn main() -> iced::Result {
    if std::env::args().nth(1).as_deref() == Some("--check-postman") {
        println!("{}", migrate::report());
        return Ok(());
    }
    app::run()
}
