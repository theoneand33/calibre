# Shelf (Rust rewrite)

A Rust ebook library manager with a [Rune](https://github.com/anomalyco/rune) desktop UI. It has its own design: it does not copy Calibre's layout or icons. The Python tree is untouched.

| Crate | Role |
|---|---|
| `shelf-core` | Library store (SQLite + `books/<id>/` files), metadata, reading progress, EPUB reading, search language, sorting, plugin API (converters, device drivers, readers), page layout for reading |
| `shelf-plugins` | Plugins that ship installed and **start disabled** |
| `shelf-cli` | `shelf`: the headless CLI (works over SSH and in CI) |
| `shelf-gui` | `shelf-gui`: the Rune desktop app |

Core features (always on): add books (with EPUB metadata, or `Title - Author.ext` guessed from the file name), search, sort, edit metadata, remove, open files.

Built-in plugins, off until enabled per library:

| id | Kind | What it does |
|---|---|---|
| `fb2-metadata` | metadata reader | Reads FictionBook `.fb2` metadata when books are added |
| `txt-export` | converter | EPUB → TXT |
| `mobi-output` | converter | EPUB → MOBI (classic MOBI, which every Kindle reads; not KF8/AZW3) |
| `kepub-output` | converter | EPUB → Kobo KEPUB (sentence spans for page counts and stats) |
| `reader` | reader | Reads EPUB and TXT in the app, saving your place |
| `kobo` | device | Kobo over USB: send/remove books, progress from the Kobo database and KOReader, tags → Kobo collections |
| `kindle` | device | Kindles that mount as a drive: send (converting EPUB to MOBI), remove, KOReader progress |
| `mtp` | device | Phones, tablets and 2024+ Kindles over MTP, with Shelf's own MTP client (no system MTP needed) |
| `email` | book action | Emails books over SMTP, such as to a Send-to-Kindle address |
| `send-to-folder` | book action | Copies books to an e-reader or synced folder |
| `open-library` | book action | Fills missing metadata from openlibrary.org |
| `content-server` | service | HTML, JSON (`/api/books`), OPDS (`/opds`) and downloads over HTTP |

## Use

```sh
cargo build                     # core, plugins, CLI (no GPU stack)
cargo build -p shelf-gui        # desktop app; Linux needs libxkbcommon + wayland-client dev packages
export SHELF_LIBRARY=~/Books    # default: ~/Shelf

shelf add *.epub
shelf list 'author:le guin -tag:poetry' --sort added
shelf set 3 --tags "SF, Classics" --series Hainish --series-index 2
shelf plugins list
shelf plugins enable content-server
shelf plugins set content-server listen 0.0.0.0:8080
shelf plugins serve content-server

shelf plugins enable kobo
shelf devices                               # found automatically; --mount <dir> adds a place to look
shelf device send 1 3 4                     # converts when the device reads none of a book's formats
shelf device sync 1                         # progress back, tags to collections
shelf convert mobi 3

shelf-gui                                   # window
shelf-gui --snap out.png --scene reader     # headless render; SHELF_MOUNTS adds device folders
```

Search: words match title, authors, tags, series and publisher. Also supported: `"quoted phrases"`, `field:value` (`title author tag series publisher format language isbn`), `field:=exact` and `-excluded`.

## Adding a plugin

Implement `shelf_core::plugin::Plugin`. Give it a static `Manifest` (id, name, description, settings) and return one or more capabilities: `MetadataReader`, `BookAction`, `Service`, `Converter`, `DeviceDriver` or `BookReader`. Then add it to `shelf_plugins::builtin()`. Enabled state and settings live in the library's prefs, so the CLI and the GUI share them.

![Library, dark](screenshots/library-dark.png)
![Library, light](screenshots/library-light.png)
![Plugins](screenshots/plugins.png)
![Device](screenshots/device.png)
![Reader](screenshots/reader.png)

On Linux, MTP needs read/write access to the USB device (a udev rule), and a file manager that already holds the device must let go of it first.
