# Dak

*डाक, Hindi for "post".* A small native replacement for the parts of Postman we use: collections, environments, requests and `pm.*` tests.

    cargo run --release    # run it (macOS, Windows, Linux, WSL)
    ./bundle.sh            # build "target/Dak.app" for macOS
    cargo test

Building needs Rust 1.95 and a C compiler: Xcode command line tools, Visual Studio Build Tools, or `build-essential`. On Linux and WSL also install `zenity` for the file dialogs. WSL needs Windows 11 or WSLg to show windows.

**Moving from Postman:** if Postman is installed, the app offers to import from it at the first start (later: ➕ → Import from Postman). It reads Postman's local database, or your Postman account with an API key, which also gets collections that are only in the cloud. Under WSL it finds Postman on the Windows side. If an import comes up short, `dak --check-postman` prints which records exist, by field name only and without content (on Windows add `| more` to see it).

**Export:** ➕ → Export everything writes a folder with one Postman file per collection and environment. Load it by dragging the folder into Postman's Import window, or with ➕ → Import folder in Dak, which skips what is already there. The files contain secret variable values.

**Data** is in `dak` inside `~/Library/Application Support`, `%APPDATA%` or `~/.config` (set `DAK_DIR` to change it), as plain Postman JSON. A folder from before the rename (`api-client`) is moved there at the first start. Tokens and passwords are stored unencrypted, readable only by your user.

**Shortcuts:** ⌘↩ send, ⌘S save, ⌘N new, ⌘W close tab, ⌘F find in the response (Ctrl outside macOS). Right-click a collection, folder or request for more.

**Drawing:** the interface uses [Iced](https://iced.rs) with its software renderer, which needs a fraction of the memory of the GPU one and also works without a graphics card (WSL).

**Scripts:** `pm.test`, `pm.expect` (common Chai checks), `pm.response`, `pm.request`, `pm.sendRequest`, all variable scopes, timers and `await` work. `require`, `CryptoJS`, `lodash`, `moment`, `jsonSchema`, `pm.cookies` and `pm.vault` do not; using them fails with an error.

**Not supported:** collection runner, WebSocket, gRPC, mock servers, cloud sync, and auth types other than bearer, basic, API key and pasted OAuth 2.0 tokens. Imported settings for these are kept in the file.

| File | Purpose |
| --- | --- |
| `src/model.rs` | Postman format, variables |
| `src/http.rs` | Building and sending requests, cURL |
| `src/script.rs`, `src/sandbox.js` | Running scripts, the `pm` API |
| `src/store.rs` | Files on disk |
| `src/migrate.rs`, `src/indexeddb.rs` | Import from Postman |
| `src/app.rs` | State of the window and every action |
| `src/view.rs`, `src/style.rs`, `src/editor.rs` | Layout, look, and text fields |
| `assets/` | Fonts and icons, with their licenses, and the app icon (`icon.svg` is the original) |
