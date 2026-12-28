<div align="center">

<img src="assets/icon.svg" width="140" alt="Dak icon: a letter D that is also an envelope">

# Dak

**Tiny. Fast. Delivered.**

A native API client in Rust that opens your Postman collections, without the weight.

![Rust 1.95+](https://img.shields.io/badge/Rust-1.95%2B-2A53D8)
![macOS, Windows, Linux](https://img.shields.io/badge/macOS_·_Windows_·_Linux-5B8CFF)
![GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-2A53D8)

</div>

*Dak* (डाक) is Hindi for "post". You write a request, it brings back the answer. No account, no cloud, no Electron, no AI assistant.

| | |
| --- | --- |
| 💾 **5.4 MB** | the whole app on macOS |
| 🧠 **18 MB** | of memory when idle, measured on Linux |
| 😴 **0% CPU** | when you are not using it |

## What you get

- 📬 **Your Postman data, moved in for you.** Dak finds an installed Postman and offers to import your collections and environments.
- 🧪 **Your tests still run.** `pm.test`, `pm.expect`, `pm.sendRequest`, variables in every scope.
- 🎨 **Variables you can see.** `{{orange}}` has a value, red does not. Hover over one in the URL to peek at it.
- 📋 **cURL in, cURL out.** Paste a command straight into the URL field, or press **Copy cURL** to share a request. The command contains the real values of your variables and tokens.
- 🚪 **No lock-in.** Everything is stored as plain Postman JSON, and **Export everything** takes it all with you.
- 🌗 **Light and dark**, following your system.

## Get started

```sh
git clone https://github.com/anurag2361/dak.git
cd dak
cargo run --release    # macOS, Windows, Linux, WSL
./bundle.sh            # or build target/Dak.app for macOS
```

You need Rust 1.95 and a C compiler: Xcode command line tools, Visual Studio Build Tools, or `build-essential`. On Linux and WSL also install `zenity` for the file dialogs. WSL needs Windows 11 or WSLg to show windows.

## Shortcuts

| Keys | Action |
| --- | --- |
| <kbd>⌘</kbd> <kbd>↩</kbd> | Send |
| <kbd>⌘</kbd> <kbd>S</kbd> | Save |
| <kbd>⌘</kbd> <kbd>N</kbd> | New request |
| <kbd>⌘</kbd> <kbd>W</kbd> | Close tab |
| <kbd>⌘</kbd> <kbd>F</kbd> | Find in the response |

Use <kbd>Ctrl</kbd> outside macOS. Right-click a collection, folder or request for more.

## Good to know

**Moving from Postman:** if Postman is installed, the app offers to import from it at the first start (later: ➕ → Import from Postman). It reads Postman's local database, or your Postman account with an API key, which also gets collections that are only in the cloud. Under WSL it finds Postman on the Windows side. If an import comes up short, `dak --check-postman` prints which records exist, by field name only and without content (on Windows add `| more` to see it).

**Export:** ➕ → Export everything writes a folder with one Postman file per collection and environment. Load it by dragging the folder into Postman's Import window, or with ➕ → Import folder in Dak, which skips what is already there. The files contain secret variable values.

**Data** is in `dak` inside `~/Library/Application Support`, `%APPDATA%` or `~/.config` (set `DAK_DIR` to change it), as plain Postman JSON. A folder from before the rename (`api-client`) is moved there at the first start. Tokens and passwords are stored unencrypted, readable only by your user.

**Drawing:** the interface uses [Iced](https://iced.rs) with its software renderer, which needs a fraction of the memory of the GPU one and also works without a graphics card (WSL).

**Scripts:** `pm.test`, `pm.expect` (common Chai checks), `pm.response`, `pm.request`, `pm.sendRequest`, all variable scopes, timers and `await` work. `require`, `CryptoJS`, `lodash`, `moment`, `jsonSchema`, `pm.cookies` and `pm.vault` do not; using them fails with an error.

**Not supported:** collection runner, WebSocket, gRPC, mock servers, cloud sync, and auth types other than bearer, basic, API key and pasted OAuth 2.0 tokens. Imported settings for these are kept in the file.

## Inside

`cargo test` runs the tests.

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

## License

[GPL-3.0](LICENSE). The fonts and icons have [their own licenses](assets/LICENSES.txt).

Dak is an independent project, not affiliated with Postman, Inc.
