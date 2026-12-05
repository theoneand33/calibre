//! `shelf`: manage a library from the command line, headless.

use std::path::PathBuf;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use shelf_core::metadata::{split_names, split_tags};
use shelf_core::device::Device;
use shelf_core::{BookId, Library, Plugins, Query, Sort};

#[derive(Parser)]
#[command(name = "shelf", version, about = "Manage an ebook library")]
struct Cli {
    /// Library folder [default: $SHELF_LIBRARY, else ~/Shelf]
    #[arg(long, short = 'l', global = true)]
    library: Option<PathBuf>,
    /// Also look for devices mounted here (repeatable); removable drives are found on their own
    #[arg(long, global = true)]
    mount: Vec<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add book files
    Add { files: Vec<PathBuf> },
    /// List books matching a search
    List {
        /// Search terms: words, "quoted phrases", field:value (title, author, tag, series,
        /// publisher, format, language, isbn), field:=exact, -excluded
        query: Vec<String>,
        /// Order: title, author or added
        #[arg(long, default_value = "title")]
        sort: String,
        /// Print JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Show one book's metadata and files
    Show { id: BookId },
    /// Change a book's metadata; only the given fields change
    Set {
        id: BookId,
        #[arg(long)]
        title: Option<String>,
        /// Separate several with `&`
        #[arg(long)]
        authors: Option<String>,
        /// Comma-separated
        #[arg(long)]
        tags: Option<String>,
        #[arg(long)]
        series: Option<String>,
        #[arg(long)]
        series_index: Option<f64>,
        #[arg(long)]
        publisher: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        isbn: Option<String>,
        #[arg(long)]
        pubdate: Option<String>,
        #[arg(long)]
        description: Option<String>,
    },
    /// Delete books and their files
    Remove { ids: Vec<BookId> },
    /// Add a format to books with an enabled converter, such as mobi, kepub or txt
    Convert { format: String, ids: Vec<BookId> },
    /// List connected e-readers that enabled device plugins find
    Devices,
    /// Work with one connected e-reader
    #[command(subcommand)]
    Device(DeviceCommand),
    /// Manage the pre-installed plugins
    #[command(subcommand)]
    Plugins(PluginCommand),
}

#[derive(Subcommand)]
enum PluginCommand {
    /// List plugins with their state and settings
    List,
    Enable { id: String },
    Disable { id: String },
    /// Change a plugin setting
    Set { id: String, key: String, value: String },
    /// Run a plugin's action on books (all books when none are given)
    Run { id: String, books: Vec<BookId> },
    /// Run a plugin's service until interrupted
    Serve { id: String },
}

#[derive(Subcommand)]
enum DeviceCommand {
    /// List the books on a device
    Books { device: String },
    /// Copy books to a device, converting when it reads none of a book's formats
    Send { device: String, ids: Vec<BookId> },
    /// Delete files from a device, by the paths `device books` shows
    Remove { device: String, paths: Vec<String> },
    /// Bring reading progress back and update collections
    Sync { device: String },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let root = cli.library.unwrap_or_else(shelf_core::default_library_root);
    let mut lib = Library::open(&root)?;
    let plugins = shelf_plugins::builtin();
    match cli.command {
        Command::Add { files } => {
            if files.is_empty() {
                bail!("give one or more files to add");
            }
            for file in files {
                let id = plugins.import(&mut lib, &file)?;
                println!("{id}\t{}", lib.book(id)?.meta.title);
            }
        }
        Command::List { query, sort, json } => {
            let Some(sort) = Sort::parse(&sort) else { bail!("unknown sort {sort:?}: use title, author or added") };
            let q = Query::parse(&query.join(" "));
            let mut books: Vec<_> = lib.books()?.into_iter().filter(|b| q.matches(b)).collect();
            sort.apply(&mut books);
            if json {
                println!("{}", serde_json::to_string_pretty(&books)?);
            } else {
                for b in &books {
                    let formats: Vec<_> = b.formats.iter().map(|f| f.ext.as_str()).collect();
                    println!("{}\t{}\t{}\t{}", b.id, b.meta.title, b.meta.authors.join(" & "), formats.join(","));
                }
            }
        }
        Command::Show { id } => {
            let b = lib.book(id)?;
            let m = &b.meta;
            let series = m.series.as_ref().map(|s| format!("{s} #{}", m.series_index)).unwrap_or_default();
            for (label, value) in [
                ("Title", m.title.clone()),
                ("Authors", m.authors.join(" & ")),
                ("Tags", m.tags.join(", ")),
                ("Series", series),
                ("Publisher", m.publisher.clone()),
                ("Published", m.pubdate.clone()),
                ("Language", m.language.clone()),
                ("ISBN", m.isbn.clone()),
            ] {
                if !value.is_empty() {
                    println!("{label:<10} {value}");
                }
            }
            if let Some(r) = &b.reading {
                let state = if r.finished { "finished".to_string() } else { format!("{:.0}%", r.percent) };
                println!("{:<10} {state}, last read {}", "Progress", r.last_read);
            }
            for f in &b.formats {
                println!("{:<10} {}", f.ext.to_uppercase(), lib.format_path(id, &f.ext)?.display());
            }
            if !m.description.is_empty() {
                println!("\n{}", m.description);
            }
        }
        Command::Set {
            id,
            title,
            authors,
            tags,
            series,
            series_index,
            publisher,
            language,
            isbn,
            pubdate,
            description,
        } => {
            let mut m = lib.book(id)?.meta;
            let set = |dst: &mut String, v: Option<String>| {
                if let Some(v) = v {
                    *dst = v;
                }
            };
            set(&mut m.title, title);
            set(&mut m.publisher, publisher);
            set(&mut m.language, language);
            set(&mut m.isbn, isbn);
            set(&mut m.pubdate, pubdate);
            set(&mut m.description, description);
            if let Some(a) = authors {
                m.authors = split_names(&a);
            }
            if let Some(t) = tags {
                m.tags = split_tags(&t);
            }
            if let Some(s) = series {
                m.series = Some(s).filter(|s| !s.is_empty());
            }
            if let Some(i) = series_index {
                m.series_index = i;
            }
            lib.update(id, &m)?;
        }
        Command::Remove { ids } => {
            for id in ids {
                lib.remove(id)?;
            }
        }
        Command::Plugins(cmd) => plugin_command(&mut lib, &plugins, cmd)?,
        Command::Convert { format, ids } => {
            if ids.is_empty() {
                bail!("give the ids of the books to convert");
            }
            for id in ids {
                plugins.convert(&mut lib, id, &format.to_ascii_lowercase())?;
                println!("{id}\t{}", lib.format_path(id, &format.to_ascii_lowercase())?.display());
            }
        }
        Command::Devices => {
            let devices = plugins.devices(&lib, &mounts(cli.mount));
            if devices.is_empty() {
                println!("No devices found. Enable a device plugin (kobo, kindle, mtp) and connect the reader.");
            }
            for (i, d) in devices.iter().enumerate() {
                let info = d.info();
                println!("{}\t{}\t{}\t{}\t{}", i + 1, info.name, info.driver, info.id, info.detail);
            }
        }
        Command::Device(cmd) => device_command(&mut lib, &plugins, &mounts(cli.mount), cmd)?,
    }
    Ok(())
}

/// Where to look for devices: removable drives plus any given on the command line.
fn mounts(extra: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut all = shelf_core::device::mount_points();
    all.extend(extra);
    all
}

fn device_command(lib: &mut Library, plugins: &Plugins, mounts: &[PathBuf], cmd: DeviceCommand) -> Result<()> {
    let devices = plugins.devices(lib, mounts);
    let pick = |name: &str| -> Result<Box<dyn Device>> {
        let mut devices = devices.into_iter().enumerate();
        let found = devices.find(|(i, d)| name == (i + 1).to_string() || d.info().id == name).map(|(_, d)| d);
        found.ok_or_else(|| anyhow::anyhow!("no device {name:?}; `shelf devices` lists them by number and id"))
    };
    match cmd {
        DeviceCommand::Books { device } => {
            for b in pick(&device)?.books()? {
                let from = b.book_id.map(|id| format!("book {id}")).unwrap_or_default();
                println!("{}\t{}\t{}\t{}", b.path, b.title, b.authors.join(" & "), from);
            }
        }
        DeviceCommand::Send { device, ids } => {
            if ids.is_empty() {
                bail!("give the ids of the books to send");
            }
            println!("{}", plugins.send_to_device(lib, pick(&device)?.as_mut(), &ids)?);
        }
        DeviceCommand::Remove { device, paths } => {
            let mut dev = pick(&device)?;
            for path in paths {
                dev.remove(&path)?;
            }
        }
        DeviceCommand::Sync { device } => println!("{}", plugins.sync_device(lib, pick(&device)?.as_mut())?),
    }
    Ok(())
}

fn plugin_command(lib: &mut Library, plugins: &Plugins, cmd: PluginCommand) -> Result<()> {
    match cmd {
        PluginCommand::List => {
            for p in plugins.all() {
                let m = p.manifest();
                let state = if plugins.is_enabled(lib, m.id)? { "enabled" } else { "disabled" };
                println!("{:<16} {:<9} {}", m.id, state, m.description);
                let settings = plugins.settings(lib, m.id)?;
                for s in m.settings {
                    println!("{:<16}   {} = {:?}", "", s.key, settings.get(s.key));
                }
            }
        }
        PluginCommand::Enable { id } => plugins.set_enabled(lib, &id, true)?,
        PluginCommand::Disable { id } => plugins.set_enabled(lib, &id, false)?,
        PluginCommand::Set { id, key, value } => plugins.set_setting(lib, &id, &key, &value)?,
        PluginCommand::Run { id, books } => {
            let books = if books.is_empty() { lib.books()?.iter().map(|b| b.id).collect() } else { books };
            println!("{}", plugins.run_action(lib, &id, &books)?);
        }
        PluginCommand::Serve { id } => {
            let running = plugins.start_service(lib, &id)?;
            println!("{} running at {}", id, running.address());
            loop {
                std::thread::park();
            }
        }
    }
    Ok(())
}
