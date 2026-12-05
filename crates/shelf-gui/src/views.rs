//! What the window shows: a sidebar, the book list with search, a detail pane, device pages,
//! the reader and the plugins page.

use std::sync::OnceLock;

use rune::{Cx, El, FileDialogOptions, GrowthSpec, ScrollSpec, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Switch, TextInput};
use shelf_core::document::Block;
use shelf_core::{Book, Sort};

use crate::state::{EditForm, Page, ReaderState, State, format_index};
use crate::theme::{self, Theme};

const BOOK_EXTENSIONS: &[&str] = &["epub", "pdf", "mobi", "azw3", "fb2", "txt", "cbz", "djvu", "docx", "rtf"];

fn themes(dark: bool) -> &'static Theme {
    static LIGHT: OnceLock<Theme> = OnceLock::new();
    static DARK: OnceLock<Theme> = OnceLock::new();
    if dark { DARK.get_or_init(|| theme::build(true)) } else { LIGHT.get_or_init(|| theme::build(false)) }
}

fn style(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).lh((size * 1.4).round())
}

pub fn root(s: &State, cx: &mut Cx<State>) -> El {
    let t = themes(s.force_dark.unwrap_or_else(|| cx.system_dark()));
    let main = match (s.page, &s.reader) {
        (Page::Reader, Some(r)) => reader_page(r, t),
        (Page::Device, _) => device_page(s, t),
        (Page::Plugins, _) => plugins_page(s, t),
        _ => library_page(s, t),
    };
    row()
        .w_full()
        .h_full()
        .fill(t.kit.c.page)
        .child(sidebar(s, t))
        .child(el().w(1.0).h_full().fill(t.divider))
        .child(col().grow(1.0).min_w(0.0).h_full().child(main).child(status_bar(s, t)))
        .on_drop_files(|s: &mut State, paths: &[std::path::PathBuf], _: &mut Tx| s.import(paths))
}

fn sidebar(s: &State, t: &Theme) -> El {
    let k = &t.kit;
    let nav = |label: &'static str, page: Page, count: Option<usize>| {
        let on = s.page == page;
        let mut item = row()
            .key(format!("nav-{label}"))
            .role("button")
            .label(label)
            .h(32.0)
            .px(10.0)
            .center_y()
            .justify_between()
            .radius(k.radius.md)
            .hover(t.selection)
            .on_press(move |s: &mut State| s.page = page)
            .child(text(label).font(style(13.0, if on { 600.0 } else { 450.0 })).color(k.c.text_base));
        if on {
            item = item.fill(t.selection);
        }
        if let Some(n) = count {
            item = item.child(text(n.to_string()).font(style(12.0, 450.0)).color(k.c.text_muted));
        }
        item
    };
    let enabled = s.plugins.enabled(&s.lib).count();
    let mut col_ = col()
        .w(220.0)
        .h_full()
        .fill(t.sidebar)
        .padding(14.0)
        .gap(4.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .pb(14.0)
                .child(el().size(22.0, 26.0).radius(4.0).fill(t.accent))
                .child(text("Shelf").font(style(17.0, 650.0)).color(k.c.text_strong)),
        )
        .child(nav("Library", Page::Library, Some(s.books.len())))
        .child(nav("Plugins", Page::Plugins, Some(enabled)));

    let device_plugins = s.plugins.enabled(&s.lib).any(|p| p.device_driver().is_some());
    if device_plugins {
        col_ = col_.child(text("DEVICES").font(style(11.0, 600.0)).color(k.c.text_faint).pt(18.0).pb(4.0).px(10.0));
        if s.devices.is_empty() {
            col_ = col_.child(text("Connect a reader by USB").font(style(12.5, 450.0)).color(k.c.text_faint).px(10.0));
        }
        for d in &s.devices {
            let info = d.info();
            let id = info.id.clone();
            let on = s.page == Page::Device && s.open_device.as_deref() == Some(info.id.as_str());
            let mut item = row()
                .key(format!("device-{}", info.id))
                .role("button")
                .label(info.name.clone())
                .h(32.0)
                .px(10.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.md)
                .hover(t.selection)
                .on_press(move |s: &mut State| s.show_device(&id))
                .child(el().size(7.0, 7.0).radius(4.0).fill(t.accent))
                .child(text(info.name.clone()).font(style(13.0, if on { 600.0 } else { 450.0 })).color(k.c.text_base).truncate().shrink());
            if on {
                item = item.fill(t.selection);
            }
            col_ = col_.child(item);
        }
    }

    let tags = top_tags(&s.books, 14);
    if !tags.is_empty() {
        col_ = col_.child(
            text("TAGS").font(style(11.0, 600.0)).color(k.c.text_faint).pt(18.0).pb(4.0).px(10.0),
        );
        let mut list = col().gap(1.0);
        for (tag, n) in tags {
            let query = format!("tag:=\"{tag}\"");
            let active = s.search.text == query;
            let mut item = row()
                .key(format!("tag-{tag}"))
                .role("button")
                .label(tag.clone())
                .h(26.0)
                .px(10.0)
                .center_y()
                .justify_between()
                .radius(k.radius.sm)
                .hover(t.selection)
                .on_press(move |s: &mut State| {
                    let q = if s.search.text == query { String::new() } else { query.clone() };
                    s.set_search(&q);
                })
                .child(text(tag).font(style(12.5, 450.0)).color(k.c.text_base).truncate().shrink())
                .child(text(n.to_string()).font(style(11.5, 450.0)).color(k.c.text_faint));
            if active {
                item = item.fill(t.selection);
            }
            list = list.child(item);
        }
        col_ = col_.child(list.scroll(ScrollSpec::default()).shrink().min_h(0.0));
    }
    col_.child(el().grow(1.0)).child(
        Button::new("Add books…")
            .variant(ButtonVariant::Submit)
            .on_press_tx(|_: &mut State, tx: &mut Tx| {
                let options = FileDialogOptions { title: "Add books".into(), ..Default::default() }
                    .filter("Books", BOOK_EXTENSIONS);
                tx.open_files(options, |s: &mut State, result, _| match result {
                    Ok(Some(paths)) => s.import(&paths),
                    Ok(None) => {}
                    Err(e) => s.status = Some(crate::state::Status { text: e.to_string(), error: true }),
                });
            })
            .build(k)
            .key("add-books"),
    )
}

/// The most used tags with their book counts, most used first.
fn top_tags(books: &[Book], max: usize) -> Vec<(String, usize)> {
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for b in books {
        for t in &b.meta.tags {
            *counts.entry(t.as_str()).or_default() += 1;
        }
    }
    let mut v: Vec<_> = counts.into_iter().map(|(t, n)| (t.to_string(), n)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v.truncate(max);
    v
}

fn library_page(s: &State, t: &Theme) -> El {
    let k = &t.kit;
    let mut sorts = row().gap(2.0);
    for sort in Sort::ALL {
        let label = match sort {
            Sort::Title => "Title",
            Sort::Author => "Author",
            Sort::Added => "Recent",
        };
        sorts = sorts.child(
            Button::new(label)
                .variant(if s.sort == sort { ButtonVariant::Neutral } else { ButtonVariant::GhostMuted })
                .pressed(s.sort == sort)
                .on_press(move |s: &mut State| s.set_sort(sort))
                .build(k)
                .key(format!("sort-{}", sort.name())),
        );
    }
    let search = TextInput::new(&s.search)
        .placeholder("Search: title, author, tag:fiction, format:epub, -excluded")
        .label("Search")
        .clear_button()
        .width(None)
        .on_edit(|s: &mut State| &mut s.search)
        .on_change(|s: &mut State, _: &mut Tx| s.apply_filter())
        .build(k)
        .key("search");
    let header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .px(20.0)
        .pt(16.0)
        .pb(12.0)
        .child(col().grow(1.0).min_w(0.0).child(search))
        .child(sorts);
    let count = if s.shown.len() == s.books.len() {
        format!("{} books", s.books.len())
    } else {
        format!("{} of {} books", s.shown.len(), s.books.len())
    };
    let dark = t.dark;
    let list_head = row()
        .px(20.0)
        .pb(6.0)
        .child(text(count).font(style(12.0, 500.0)).color(k.c.text_muted));
    let body = if s.books.is_empty() {
        empty_library(t)
    } else if s.shown.is_empty() {
        col().grow(1.0).center().child(text("No books match this search").font(style(14.0, 450.0)).color(k.c.text_muted))
    } else {
        col().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(
            col().key("rows").px(12.0).pb(12.0).growth(GrowthSpec::default()).virtual_rows(
                s.shown.len(),
                60.0,
                |s: &State, i| s.books[s.shown[i]].id.to_string().into(),
                // Rows build later, during layout; they take the appearance this view resolved.
                move |s: &State, i| {
                    let b = &s.books[s.shown[i]];
                    book_row(b, s.selected == Some(b.id), themes(dark))
                },
            ),
        )
    };
    let list = col().grow(1.0).min_w(0.0).h_full().child(header).child(list_head).child(body);
    let mut page = row().grow(1.0).min_h(0.0).w_full().child(list);
    if let Some(book) = s.selected_book() {
        page = page.child(el().w(1.0).h_full().fill(t.divider)).child(detail(s, book, t));
    }
    page
}

fn empty_library(t: &Theme) -> El {
    let k = &t.kit;
    col()
        .grow(1.0)
        .center()
        .gap(8.0)
        .child(text("Your library is empty").font(style(18.0, 600.0)).color(k.c.text_strong))
        .child(
            text("Drop ebook files anywhere in this window, or use Add books.")
                .font(style(13.5, 450.0))
                .color(k.c.text_muted),
        )
}

fn tile(title: &str, w: f32, h: f32, t: &Theme) -> El {
    let initial: String = title.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    el()
        .size(w, h)
        .radius(w * 0.12)
        .fill(theme::tile_color(title, t.dark))
        .center()
        .child(text(initial).font(style(h * 0.42, 650.0)).color(rune::Color::WHITE.alpha(0.92)))
}

fn book_row(b: &Book, selected: bool, t: &Theme) -> El {
    let k = &t.kit;
    let id = b.id;
    let authors = if b.meta.authors.is_empty() { "Unknown author".to_string() } else { b.meta.authors.join(", ") };
    let mut formats = row().gap(4.0);
    for f in &b.formats {
        formats = formats.child(
            text(f.ext.to_uppercase())
                .font(style(10.5, 600.0))
                .color(k.c.text_muted)
                .px(6.0)
                .py(1.0)
                .radius(4.0)
                .border(1.0, t.divider),
        );
    }
    let mut r = row()
        .key(format!("book-{id}"))
        .role("button")
        .label(b.meta.title.clone())
        .h(60.0)
        .px(8.0)
        .gap(12.0)
        .center_y()
        .radius(k.radius.md)
        .hover(t.selection.alpha(0.55))
        .on_press(move |s: &mut State| s.select(id))
        .child(tile(&b.meta.title, 32.0, 44.0, t))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(b.meta.title.clone()).font(style(14.0, 550.0)).color(k.c.text_strong).truncate())
                .child(text(authors).font(style(12.5, 450.0)).color(k.c.text_muted).truncate()),
        );
    if let Some(series) = &b.meta.series {
        r = r.child(
            text(format!("{series} · {}", format_index(b.meta.series_index)))
                .font(style(12.0, 450.0))
                .color(k.c.text_faint)
                .truncate()
                .max_w(180.0),
        );
    }
    r = r.child(formats);
    if selected {
        r = r.fill(t.selection);
    }
    r
}

fn field_row(label: &str, value: String, t: &Theme) -> El {
    let k = &t.kit;
    row()
        .gap(12.0)
        .items_start()
        .child(text(label.to_string()).font(style(12.0, 500.0)).color(k.c.text_faint).w(76.0))
        .child(text(value).font(style(13.0, 450.0)).color(k.c.text_base).wrap().grow(1.0).min_w(0.0))
}

fn detail(s: &State, b: &Book, t: &Theme) -> El {
    let k = &t.kit;
    let m = &b.meta;
    let mut pane = col().w(340.0).h_full().padding(20.0).gap(14.0);
    pane = pane.child(
        row()
            .gap(14.0)
            .items_start()
            .child(tile(&m.title, 64.0, 88.0, t))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(4.0)
                    .child(text(m.title.clone()).font(style(17.0, 650.0)).color(k.c.text_strong).wrap())
                    .child(
                        text(if m.authors.is_empty() { "Unknown author".into() } else { m.authors.join(", ") })
                            .font(style(13.0, 450.0))
                            .color(k.c.text_muted)
                            .wrap(),
                    ),
            ),
    );

    if let Some(form) = &s.edit {
        return pane.child(edit_form(form, t)).scroll(ScrollSpec::default());
    }

    let mut fields = col().gap(8.0);
    let series = m.series.as_ref().map(|x| format!("{x} #{}", format_index(m.series_index)));
    for (label, value) in [
        ("Series", series.unwrap_or_default()),
        ("Tags", m.tags.join(", ")),
        ("Publisher", m.publisher.clone()),
        ("Published", m.pubdate.clone()),
        ("Language", m.language.clone()),
        ("ISBN", m.isbn.clone()),
        ("Progress", b.reading.as_ref().map(progress_text).unwrap_or_default()),
    ] {
        if !value.is_empty() {
            fields = fields.child(field_row(label, value, t));
        }
    }
    pane = pane.child(fields);

    let mut files = row().gap(6.0).flex_wrap();
    for f in &b.formats {
        let (id, ext) = (b.id, f.ext.clone());
        files = files.child(
            Button::new(format!("Open {}", f.ext.to_uppercase()))
                .variant(ButtonVariant::Outline)
                .on_press_tx(move |s: &mut State, tx: &mut Tx| match s.lib.format_path(id, &ext) {
                    Ok(path) => {
                        if let Err(e) = tx.open_path(&path) {
                            s.status = Some(crate::state::Status { text: e.to_string(), error: true });
                        }
                    }
                    Err(e) => s.status = Some(crate::state::Status { text: e.to_string(), error: true }),
                })
                .build(k)
                .key(format!("open-{}", f.ext)),
        );
    }
    pane = pane.child(files);

    let mut actions = row().gap(6.0).flex_wrap();
    if s.plugins.reader_for(&s.lib, b).is_some() {
        let label = if b.reading.as_ref().is_some_and(|r| r.percent > 0.0 && !r.finished) { "Continue reading" } else { "Read" };
        actions = actions.child(
            Button::new(label).variant(ButtonVariant::Submit).on_press(|s: &mut State| s.open_reader()).build(k).key("read"),
        );
    }
    actions = actions.child(Button::new("Edit").on_press(|s: &mut State| s.start_edit()).build(k).key("edit"));
    for format in s.plugins.conversions(&s.lib, b) {
        actions = actions.child(
            Button::new(format!("Convert to {}", format.to_uppercase()))
                .on_press(move |s: &mut State| s.convert_selected(format))
                .build(k)
                .key(format!("convert-{format}")),
        );
    }
    for d in &s.devices {
        let id = d.info().id.clone();
        actions = actions.child(
            Button::new(format!("Send to {}", d.info().name))
                .on_press(move |s: &mut State| s.send_selected(&id))
                .build(k)
                .key(format!("send-{}", d.info().id)),
        );
    }
    for p in s.plugins.enabled(&s.lib) {
        if let Some(action) = p.book_action() {
            let id = p.manifest().id;
            actions = actions.child(
                Button::new(action.label())
                    .on_press(move |s: &mut State| s.run_action(id))
                    .build(k)
                    .key(format!("action-{id}")),
            );
        }
    }
    pane = pane.child(actions);

    if !m.description.is_empty() {
        pane = pane.child(text(strip_tags(&m.description)).font(style(13.0, 450.0)).color(k.c.text_base).wrap());
    }
    pane = pane.child(el().grow(1.0)).child(
        Button::new(if s.confirm_remove { "Click again to delete files" } else { "Remove book" })
            .variant(if s.confirm_remove { ButtonVariant::Danger } else { ButtonVariant::GhostMuted })
            .on_press(|s: &mut State| s.remove_selected())
            .build(k)
            .key("remove"),
    );
    pane.scroll(ScrollSpec::default())
}

fn progress_text(r: &shelf_core::Reading) -> String {
    let day = r.last_read.get(..10).unwrap_or_default();
    let state = if r.finished { "Finished".to_string() } else { format!("{:.0}% read", r.percent) };
    if day.is_empty() { state } else { format!("{state} · {day}") }
}

/// Descriptions in EPUBs are often HTML; the pane shows them as text.
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn edit_form(f: &EditForm, t: &Theme) -> El {
    let k = &t.kit;
    let input = |label: &'static str, edit: &rune::TextEdit, field: fn(&mut EditForm) -> &mut rune::TextEdit| {
        col()
            .gap(4.0)
            .child(text(label).font(style(12.0, 500.0)).color(k.c.text_muted))
            .child(
                TextInput::new(edit)
                    .label(label)
                    .width(None)
                    .on_edit(move |s: &mut State| field(s.edit.as_mut().expect("edit form is open")))
                    .on_submit(|s: &mut State, _: &mut Tx| s.save_edit())
                    .build(k)
                    .key(format!("edit-{label}")),
            )
    };
    col()
        .gap(10.0)
        .child(input("Title", &f.title, |f| &mut f.title))
        .child(input("Authors (separate with &)", &f.authors, |f| &mut f.authors))
        .child(input("Tags (comma separated)", &f.tags, |f| &mut f.tags))
        .child(
            row()
                .gap(8.0)
                .child(col().grow(1.0).child(input("Series", &f.series, |f| &mut f.series)))
                .child(col().w(70.0).child(input("Number", &f.series_index, |f| &mut f.series_index))),
        )
        .child(input("Publisher", &f.publisher, |f| &mut f.publisher))
        .child(
            row()
                .gap(8.0)
                .pt(4.0)
                .child(
                    Button::new("Save")
                        .variant(ButtonVariant::Submit)
                        .on_press(|s: &mut State| s.save_edit())
                        .build(k)
                        .key("save"),
                )
                .child(Button::new("Cancel").on_press(|s: &mut State| s.edit = None).build(k).key("cancel")),
        )
}

fn plugins_page(s: &State, t: &Theme) -> El {
    let k = &t.kit;
    let mut list = col().gap(12.0).w_full().max_w(760.0);
    list = list
        .child(text("Plugins").font(style(20.0, 650.0)).color(k.c.text_strong))
        .child(
            text("Optional features ship installed but switched off. Turn on what you need for this library.")
                .font(style(13.0, 450.0))
                .color(k.c.text_muted)
                .wrap()
                .pb(6.0),
        );
    for p in s.plugins.all() {
        let m = p.manifest();
        let id = m.id;
        let on = s.plugins.is_enabled(&s.lib, id).unwrap_or(false);
        let kind = if p.service().is_some() {
            "Service"
        } else if p.device_driver().is_some() {
            "Device"
        } else if p.converter().is_some() {
            "Converter"
        } else if p.book_reader().is_some() {
            "Reader"
        } else if p.book_action().is_some() {
            "Book action"
        } else {
            "Metadata reader"
        };
        let mut card = col()
            .key(format!("plugin-{id}"))
            .gap(10.0)
            .padding(16.0)
            .radius(k.radius.lg)
            .fill(k.c.bg_base)
            .border(1.0, t.divider)
            .child(
                row()
                    .gap(12.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(3.0)
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(text(m.name).font(style(14.5, 600.0)).color(k.c.text_strong))
                                    .child(
                                        text(kind)
                                            .font(style(10.5, 600.0))
                                            .color(k.c.text_muted)
                                            .px(6.0)
                                            .py(1.0)
                                            .radius(4.0)
                                            .border(1.0, t.divider),
                                    ),
                            )
                            .child(text(m.description).font(style(12.5, 450.0)).color(k.c.text_muted).wrap()),
                    )
                    .child(
                        Switch::new(on)
                            .label(format!("Enable {}", m.name))
                            .hide_label()
                            .on_toggle(move |s: &mut State| s.toggle_plugin(id))
                            .build(k)
                            .key(format!("toggle-{id}")),
                    ),
            );
        if on && !m.settings.is_empty() {
            let mut settings = col().gap(8.0);
            for spec in m.settings {
                let key = spec.key;
                let Some(edit) = s.setting_edits.get(&(id, key)) else { continue };
                settings = settings.child(
                    row()
                        .gap(12.0)
                        .center_y()
                        .child(text(spec.label).font(style(12.5, 500.0)).color(k.c.text_base).w(190.0))
                        .child(
                            col().grow(1.0).min_w(0.0).child(
                                TextInput::new(edit)
                                    .label(spec.label)
                                    .placeholder(spec.default)
                                    .width(None)
                                    .on_edit(move |s: &mut State| {
                                        s.setting_edits.get_mut(&(id, key)).expect("setting field exists")
                                    })
                                    .on_submit(move |s: &mut State, _: &mut Tx| s.save_settings(id))
                                    .build(k)
                                    .key(format!("setting-{id}-{key}")),
                            ),
                        ),
                );
            }
            let mut buttons = row().gap(8.0).child(
                Button::new("Save settings")
                    .on_press(move |s: &mut State| s.save_settings(id))
                    .build(k)
                    .key(format!("save-{id}")),
            );
            if p.service().is_some() {
                let running = s.running.get(id);
                buttons = buttons.child(
                    Button::new(if running.is_some() { "Stop" } else { "Start" })
                        .variant(if running.is_some() { ButtonVariant::Outline } else { ButtonVariant::Submit })
                        .on_press(move |s: &mut State| s.toggle_service(id))
                        .build(k)
                        .key(format!("service-{id}")),
                );
                if let Some(r) = running {
                    buttons = buttons.child(
                        text(format!("Running at {}", r.address())).font(style(12.5, 500.0)).color(t.accent),
                    );
                }
            }
            card = card.child(el().h(1.0).w_full().fill(t.divider)).child(settings).child(buttons.center_y());
        }
        list = list.child(card);
    }
    col().grow(1.0).min_h(0.0).w_full().scroll(ScrollSpec::default()).child(
        col().w_full().items_center().padding(24.0).child(list),
    )
}

fn device_page(s: &State, t: &Theme) -> El {
    let k = &t.kit;
    let Some(dev) = s.open_device.as_ref().and_then(|id| s.devices.iter().find(|d| &d.info().id == id)) else {
        return col().grow(1.0).center().child(text("This device is no longer connected").font(style(14.0, 450.0)).color(k.c.text_muted));
    };
    let info = dev.info();
    let id = info.id.clone();
    let subtitle = [info.detail.as_str(), info.id.as_str()].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    let header = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .px(24.0)
        .pt(20.0)
        .pb(14.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(info.name.clone()).font(style(20.0, 650.0)).color(k.c.text_strong))
                .child(text(subtitle).font(style(12.5, 450.0)).color(k.c.text_muted).truncate()),
        )
        .child(
            Button::new("Sync progress & collections")
                .variant(ButtonVariant::Submit)
                .on_press(move |s: &mut State| s.sync_device(&id))
                .build(k)
                .key("sync"),
        );
    let formats = format!("Reads {} · select books in the library to send them", dev.formats().iter().map(|f| f.to_uppercase()).collect::<Vec<_>>().join(", "));
    let mut list = col().px(16.0).pb(16.0).gap(2.0);
    if s.device_books.is_empty() {
        list = list.child(text("No books on this device yet").font(style(13.5, 450.0)).color(k.c.text_muted).px(8.0).pt(12.0));
    }
    for b in &s.device_books {
        let path = b.path.clone();
        let authors = if b.authors.is_empty() { "Unknown author".to_string() } else { b.authors.join(", ") };
        let mut item = row()
            .key(format!("device-book-{}", b.path))
            .h(56.0)
            .px(8.0)
            .gap(12.0)
            .center_y()
            .radius(k.radius.md)
            .hover(t.selection.alpha(0.55))
            .child(tile(&b.title, 28.0, 38.0, t))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(b.title.clone()).font(style(13.5, 550.0)).color(k.c.text_strong).truncate())
                    .child(text(format!("{authors} · {}", b.path)).font(style(12.0, 450.0)).color(k.c.text_muted).truncate()),
            );
        if b.book_id.is_some() {
            item = item.child(text("In library").font(style(10.5, 600.0)).color(t.accent).px(6.0).py(1.0).radius(4.0).border(1.0, t.accent));
        }
        item = item.child(text(human_size(b.size)).font(style(12.0, 450.0)).color(k.c.text_faint).w(64.0)).child(
            Button::new("Remove")
                .variant(ButtonVariant::GhostMuted)
                .on_press(move |s: &mut State| s.remove_from_device(&path))
                .build(k)
                .key(format!("device-remove-{}", b.path)),
        );
        list = list.child(item);
    }
    col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(header)
        .child(text(formats).font(style(12.0, 500.0)).color(k.c.text_muted).px(24.0).pb(8.0))
        .child(col().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(list))
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

fn reader_page(r: &ReaderState, t: &Theme) -> El {
    let k = &t.kit;
    let page = r.pages.get(r.page).copied();
    let chapter = page.and_then(|p| r.doc.chapters.get(p.chapter));
    let percent = page.map_or(0.0, |p| r.doc.percent(&p));
    let top = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .px(16.0)
        .h(52.0)
        .child(Button::new("Back").variant(ButtonVariant::GhostMuted).on_press(|s: &mut State| s.close_reader()).build(k).key("reader-back"))
        .child(
            Button::new("Contents")
                .variant(ButtonVariant::GhostMuted)
                .pressed(r.contents)
                .on_press(|s: &mut State| {
                    if let Some(r) = s.reader.as_mut() {
                        r.contents = !r.contents;
                    }
                })
                .build(k)
                .key("contents"),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .child(text(r.title.clone()).font(style(13.0, 600.0)).color(k.c.text_strong).truncate())
                .child(text(chapter.map(|c| c.title.clone()).unwrap_or_default()).font(style(11.5, 450.0)).color(k.c.text_muted).truncate()),
        )
        .child(Button::new("A−").variant(ButtonVariant::GhostMuted).on_press(|s: &mut State| s.change_font(-1)).build(k).key("font-down"))
        .child(Button::new("A+").variant(ButtonVariant::GhostMuted).on_press(|s: &mut State| s.change_font(1)).build(k).key("font-up"));

    let mut body = col().w_full().max_w(680.0).gap(r.font * 0.8).px(24.0).py(28.0);
    if let (Some(p), Some(c)) = (page, chapter) {
        for block in &c.blocks[p.start..p.end] {
            body = body.child(match block {
                Block::Heading(h) => text(h.clone()).font(style(r.font * 1.35, 650.0)).color(k.c.text_strong).wrap().pt(r.font * 0.4),
                Block::Paragraph(x) => text(x.clone()).font(reading(r.font)).color(k.c.text_base).wrap(),
                Block::Quote(x) => row()
                    .gap(14.0)
                    .child(el().w(3.0).h_full().fill(t.divider))
                    .child(text(x.clone()).font(reading(r.font)).color(k.c.text_muted).wrap().grow(1.0).min_w(0.0)),
                Block::Preformatted(x) => text(x.clone())
                    .font(style(r.font * 0.85, 450.0).mono())
                    .color(k.c.text_base)
                    .padding(12.0)
                    .radius(k.radius.md)
                    .fill(t.sidebar),
            });
        }
    }

    let bar_w = 160.0;
    let bottom = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .px(16.0)
        .h(52.0)
        .child(Button::new("Previous").variant(ButtonVariant::Outline).on_press(|s: &mut State| s.turn(-1)).build(k).key("prev"))
        .child(el().grow(1.0))
        .child(
            el().w(bar_w)
                .h(4.0)
                .radius(2.0)
                .fill(t.divider)
                .child(el().w(bar_w * (percent / 100.0) as f32).h(4.0).radius(2.0).fill(t.accent)),
        )
        .child(
            text(format!("{:.0}% · page {} of {}", percent, r.page + 1, r.pages.len()))
                .font(style(12.0, 500.0))
                .color(k.c.text_muted),
        )
        .child(el().grow(1.0))
        .child(Button::new("Next").variant(ButtonVariant::Outline).on_press(|s: &mut State| s.turn(1)).build(k).key("next"));

    let text_area = col().key(format!("page-{}", r.page)).grow(1.0).min_h(0.0).min_w(0.0).h_full().scroll(ScrollSpec::default()).child(col().w_full().items_center().child(body));
    let mut middle = row().grow(1.0).min_h(0.0).w_full();
    if r.contents {
        let mut list = col().w(260.0).padding(10.0).gap(1.0);
        for (i, c) in r.doc.chapters.iter().enumerate() {
            let current = page.is_some_and(|p| p.chapter == i);
            let mut item = row()
                .key(format!("chapter-{i}"))
                .role("button")
                .label(c.title.clone())
                .h(30.0)
                .px(10.0)
                .center_y()
                .radius(k.radius.sm)
                .hover(t.selection)
                .on_press(move |s: &mut State| s.go_to_chapter(i))
                .child(text(c.title.clone()).font(style(12.5, if current { 600.0 } else { 450.0 })).color(k.c.text_base).truncate().shrink());
            if current {
                item = item.fill(t.selection);
            }
            list = list.child(item);
        }
        middle = middle
            .child(col().h_full().fill(t.sidebar).scroll(ScrollSpec::default()).child(list))
            .child(el().w(1.0).h_full().fill(t.divider));
    }
    middle = middle.child(text_area);
    col()
        .key("reader")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .child(top)
        .child(el().h(1.0).w_full().fill(t.divider))
        .child(middle)
        .child(el().h(1.0).w_full().fill(t.divider))
        .child(bottom)
}

/// Body text in the reader: generous line height for long reading.
fn reading(size: f32) -> TextStyle {
    TextStyle::new(size, 420.0).lh((size * 1.6).round())
}

fn status_bar(s: &State, t: &Theme) -> El {
    let k = &t.kit;
    let Some(status) = &s.status else { return el() };
    let color = if status.error { k.c.danger.fg } else { k.c.text_muted };
    row()
        .key("status")
        .w_full()
        .h(30.0)
        .px(20.0)
        .center_y()
        .fill(t.sidebar)
        .child(text(status.text.clone()).font(style(12.0, 450.0)).color(color).truncate())
}
