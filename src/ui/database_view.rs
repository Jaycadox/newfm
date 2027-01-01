use super::*;
use crate::database::{self, Page, Request};
#[derive(Default)]
pub struct Database {
    key: Option<(PathBuf, i64)>,
    request: Request,
    data: Option<Arc<Page>>,
    error: String,
    pending: bool,
    ticket: Arc<()>,
    scroll: UniformListScrollHandle,
    first: usize,
    picker: bool,
    filter: Option<Entity<InputState>>,
    copied: Option<(usize, usize)>,
}
impl Database {
    pub(super) fn export_choice(&self, path: &std::path::Path) -> Option<(String, String)> {
        if self.key.as_ref()?.0 != path {
            return None;
        }
        Some((self.request.named.clone()?, self.request.filter.clone()))
    }
    pub fn active(&self) -> bool {
        self.key.is_some()
    }
    pub fn sync(&mut self, entry: Option<&Entry>, cx: &mut Context<Browser>) {
        let key = entry.map(|e| (e.path.clone(), e.stamp));
        if key == self.key {
            return;
        }
        *self = Self {
            key,
            ..Default::default()
        };
        if entry.is_some() {
            self.load(cx)
        }
    }
    fn load(&mut self, cx: &mut Context<Browser>) {
        self.request_page(false, cx)
    }
    fn request_page(&mut self, debounce: bool, cx: &mut Context<Browser>) {
        let Some((path, _)) = self.key.clone() else {
            return;
        };
        self.pending = true;
        self.picker = false;
        self.copied = None;
        self.ticket = Arc::new(());
        let ticket = Arc::downgrade(&self.ticket);
        let live = ticket.clone();
        let request = self.request.clone();
        cx.spawn(async move |view, cx| {
            if debounce {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
            if ticket.strong_count() == 0 {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(
                    async move { database::read(&path, &request, move || live.strong_count() > 0) },
                )
                .await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let db = &mut s.database;
                db.pending = false;
                db.error.clear();
                match result {
                    Ok(p) => {
                        db.request.table = p.table;
                        db.request.named = p.tables.get(p.table).cloned();
                        db.data = Some(Arc::new(p));
                        db.scroll = UniformListScrollHandle::new()
                    }
                    Err(e) => db.error = format!("{e:#}"),
                }
                cx.notify()
            });
        })
        .detach();
        cx.notify()
    }
}
impl Browser {
    fn db_filter(&mut self, show: bool, w: &mut Window, cx: &mut Context<Self>) {
        let db = &mut self.database;
        if !show {
            db.filter = None;
            db.request.filter.clear();
            db.request.offset = 0;
            self.preview_focus.focus(w, cx);
            db.load(cx);
            return;
        }
        if db.filter.is_none() {
            let input = cx.new(|cx| {
                InputState::new(w, cx)
                    .context_menu(false)
                    .placeholder("Filter all columns…")
            });
            cx.subscribe(&input, |s, i, e, cx| {
                if !matches!(e, EditEvent::Change) || s.database.filter.as_ref() != Some(&i) {
                    return;
                }
                let db = &mut s.database;
                db.request.filter = i.read(cx).value().to_string();
                db.request.offset = 0;
                db.request_page(true, cx);
            })
            .detach();
            db.filter = Some(input);
        }
        if db.picker || db.request.schema {
            db.request.schema = false;
            db.load(cx);
        }
        db.filter.as_ref().unwrap().update(cx, |i, cx| {
            i.focus(w, cx);
            i.select_all(w, cx);
        });
        cx.notify()
    }
    pub fn database_key(
        &mut self,
        e: &KeystrokeEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.dialog.is_some() || !self.database.active() {
            return false;
        }
        let typing = self
            .database
            .filter
            .as_ref()
            .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(w));
        let focused = self.preview_focus.is_focused(w);
        let key = e.keystroke.key.as_str();
        match key {
            "f" if (typing || focused) && e.keystroke.modifiers.control => {
                self.db_filter(true, w, cx)
            }
            "escape" if focused && self.database.picker => {
                self.database.picker = false;
                self.database.scroll = Default::default();
                cx.notify()
            }
            "escape" if typing || focused && self.database.filter.is_some() => {
                self.db_filter(false, w, cx)
            }
            "enter" if typing => self.preview_focus.focus(w, cx),
            _ => return typing,
        }
        cx.stop_propagation();
        w.prevent_default();
        true
    }
    fn choose_table(&mut self, i: usize, cx: &mut Context<Self>) {
        let db = &mut self.database;
        db.first = 0;
        db.filter = None;
        db.request = Request {
            table: i,
            named: db.data.as_ref().and_then(|d| d.tables.get(i).cloned()),
            ..Default::default()
        };
        db.load(cx);
    }
    pub(super) fn database_panel(&self, panel: Div, w: &Window, cx: &Context<Self>) -> Div {
        let db = &self.database;
        let p = palette();
        let mut top = row()
            .flex_shrink_0()
            .px_2()
            .gap_1()
            .h(dp(32.))
            .border_b_1()
            .border_color(rgb(p.line))
            .child(icon("database", 16., 0x7fbce9));
        if let Some(data) = &db.data
            && !data.tables.is_empty()
        {
            top = top.child(
                row()
                    .id("tables")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .cursor_pointer()
                    .gap_1()
                    .child(
                        div().truncate().child(
                            data.tables
                                .get(db.request.table)
                                .cloned()
                                .unwrap_or_default(),
                        ),
                    )
                    .child(icon("chevron-down", 14., p.soft))
                    .child(small(format!(
                        "{}/{}",
                        db.request.table + 1,
                        data.tables.len()
                    )))
                    .on_activate(cx.listener(|s, _, _, cx| {
                        let db = &mut s.database;
                        db.picker = !db.picker;
                        db.scroll = UniformListScrollHandle::new();
                        cx.notify()
                    })),
            );
        } else {
            top = top.child(small("SQLite").flex_1())
        }
        if let Some(data) = &db.data
            && !data.tables.is_empty()
        {
            if db.pending {
                top = top.child(small("…"));
            }
            let schema = db.request.schema;
            let search = db.filter.is_some();
            top = top.child(
                button("filter-db")
                    .size(dp(25.))
                    .child(icon(
                        "search",
                        15.,
                        if search { self.accent() } else { p.soft },
                    ))
                    .tooltip(|w, cx| {
                        gpui::component::tooltip::Tooltip::new("Filter rows    Ctrl+F").build(w, cx)
                    })
                    .on_activate(cx.listener(move |s, _, w, cx| s.db_filter(!search, w, cx))),
            );
            for (show_schema, title) in [(false, "Rows"), (true, "Schema")] {
                top = top.child(
                    view_tab(
                        ("schema-db", show_schema as usize),
                        title,
                        "",
                        schema == show_schema,
                    )
                    .flex_shrink_0()
                    .on_activate(cx.listener(move |s, _, _, cx| {
                        if s.database.request.schema != show_schema {
                            s.database.request.schema = show_schema;
                            s.database.picker = false;
                            s.database.load(cx)
                        }
                    })),
                );
            }
            if let Some((path, _)) = db
                .key
                .as_ref()
                .filter(|(path, _)| database::extension(&convert::extension(path)))
            {
                let path = path.clone();
                top = top.child(tools::action("export-db", "Export", false).on_activate(
                    cx.listener(move |s, _, w, cx| s.convert_files(vec![path.clone()], w, cx)),
                ));
            }
        } else if db.pending {
            top = top.child(small("Reading…"))
        }
        top = top.child(
            button("refresh-db")
                .child(icon("refresh-cw", 15., p.soft))
                .on_activate(cx.listener(|s, _, _, cx| {
                    let db = &mut s.database;
                    if !db.error.is_empty() {
                        db.request = Default::default();
                        db.first = 0;
                        db.filter = None;
                    }
                    db.load(cx)
                })),
        );
        let mut panel = panel.child(top);
        if let Some(input) = &db.filter
            && !db.picker
            && !db.request.schema
        {
            panel = panel.child(
                row()
                    .h(dp(31.))
                    .px_1()
                    .gap_1()
                    .flex_shrink_0()
                    .child(tools::panel_input(input))
                    .child(
                        button("clear-db-filter")
                            .size(dp(22.))
                            .child(icon("x", 13., p.soft))
                            .on_activate(cx.listener(|s, _, w, cx| s.db_filter(false, w, cx))),
                    ),
            );
        }
        if !db.error.is_empty() {
            panel = panel.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(rgb(0xe89569))
                    .child(db.error.clone()),
            )
        }
        let Some(data) = &db.data else { return panel };
        if data.tables.is_empty() {
            return panel.child(small("No ordinary tables").m_3());
        }
        if !db.picker && data.schema.is_some() {
            return self.database_schema(panel, data.clone(), cx);
        }
        let width = (self.inspect_width(w) / units(1.) - 14.).max(60.);
        let first = db.first.min(data.columns.len().saturating_sub(1));
        let count = ((width / 132.).floor() as usize)
            .max(1)
            .min(data.columns.len().saturating_sub(first));
        let cell = (width / count.max(1) as f32).floor();
        let end = first + count;
        let picker = db.picker;
        if !picker {
            let mut columns = row().flex_shrink_0().h(dp(28.)).bg(rgb(p.bar));
            for i in first..end {
                let (title, kind) = &data.columns[i];
                let sort = db.request.sort.filter(|(col, _)| *col == i);
                let tip = format!("{title}  ·  {kind}");
                columns = columns.child(
                    row()
                        .id(("sql-column", i))
                        .w(dp(cell))
                        .px_2()
                        .gap_1()
                        .h_full()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.hover)))
                        .child(
                            div()
                                .truncate()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title.clone()),
                        )
                        .when_some(sort, |d, (_, desc)| {
                            d.child(icon(
                                if desc { "arrow-down" } else { "arrow-up" },
                                12.,
                                p.soft,
                            ))
                        })
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                        })
                        .on_activate(cx.listener(move |s, _, _, cx| {
                            let db = &mut s.database;
                            db.request.sort = match sort {
                                None => Some((i, false)),
                                Some((_, false)) => Some((i, true)),
                                _ => None,
                            };
                            db.request.offset = 0;
                            db.load(cx)
                        })),
                );
            }
            panel = panel.child(columns)
        }
        let n = if picker {
            data.tables.len()
        } else {
            data.rows.len()
        };
        let data = data.clone();
        let more_columns = data.more_columns;
        let more = data.more;
        let view = cx.weak_entity();
        let selected = db.copied;
        let list = uniform_list("sqlite-preview", n, move |range, _, _| {
            range
                .map(|i| {
                    let mut d = row()
                        .w(dp(width))
                        .h(dp(25.))
                        .border_b_1()
                        .border_color(rgb(p.row_line));
                    if picker {
                        let view = view.clone();
                        return d
                            .px_2()
                            .gap_2()
                            .child(icon("database", 14., p.soft))
                            .child(div().truncate().child(data.tables[i].clone()))
                            .id(("sql-table", i))
                            .cursor_pointer()
                            .hover(|d| d.bg(rgb(p.hover)))
                            .on_activate(move |_, _, cx| {
                                let _ = view.update(cx, |s, cx| {
                                    s.choose_table(i, cx);
                                });
                            })
                            .into_any_element();
                    }
                    for j in first..end {
                        let value = &data.rows[i][j];
                        let text = value.value.clone();
                        let tip = text.clone();
                        let view = view.clone();
                        d = d.child(
                            div()
                                .id(("sql-cell", i * database::COLUMNS + j))
                                .w(dp(cell))
                                .h_full()
                                .px_2()
                                .truncate()
                                .cursor_pointer()
                                .when(value.dim, |d| d.text_color(rgb(p.soft)))
                                .when(selected == Some((i, j)), |d| {
                                    d.bg(rgb(p.accent).opacity(0.3))
                                })
                                .hover(|d| d.bg(rgb(p.hover)))
                                .child(text.replace(['\n', '\r'], " "))
                                .tooltip(move |w, cx| {
                                    gpui::component::tooltip::Tooltip::new(format!(
                                        "{tip}  ·  Click to copy"
                                    ))
                                    .build(w, cx)
                                })
                                .on_activate(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                    let _ = view.update(cx, |s, cx| {
                                        s.database.copied = Some((i, j));
                                        cx.notify()
                                    });
                                }),
                        );
                    }
                    d.into_any_element()
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&db.scroll)
        .size_full();
        panel = panel.child(
            div()
                .flex_1()
                .min_h_0()
                .relative()
                .child(self.list_view(Surface::Database, &db.scroll, list, cx))
                .child(Scrollbar::vertical(&db.scroll)),
        );
        if picker {
            return panel;
        }
        let offset = db.request.offset;
        let mut bottom = row()
            .px_1()
            .h(dp(30.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgb(p.line));
        for (i, (next, enabled)) in [
            (false, db.request.column + first > 0),
            (
                true,
                end < db.data.as_ref().unwrap().columns.len() || more_columns,
            ),
            (false, offset > 0),
            (true, more),
        ]
        .into_iter()
        .enumerate()
        {
            if i == 1 {
                bottom = bottom.child(small(format!(
                    "Cols {}–{}",
                    db.request.column + first + 1,
                    db.request.column + end
                )))
            }
            if i == 2 {
                bottom = bottom.child(div().flex_1())
            }
            if i == 3 {
                bottom = bottom.child(small(if n == 0 {
                    "Empty".into()
                } else {
                    format!("{}–{}", offset + 1, offset + n)
                }))
            }
            bottom = bottom.child(
                button(("sql-nav", i))
                    .size(dp(23.))
                    .child(icon(
                        if next {
                            "chevron-right"
                        } else {
                            "chevron-left"
                        },
                        14.,
                        p.soft,
                    ))
                    .when(!enabled, |d| d.opacity(0.3))
                    .when(enabled && !db.pending, |d| {
                        d.on_activate(cx.listener(move |s, _, _, cx| {
                            let db = &mut s.database;
                            if i < 2 {
                                if next && end < db.data.as_ref().unwrap().columns.len() {
                                    db.first = end;
                                    cx.notify();
                                    return;
                                }
                                if !next && first > 0 {
                                    db.first = first.saturating_sub(count);
                                    cx.notify();
                                    return;
                                }
                                db.first = 0;
                                db.request.column = if next {
                                    db.request.column + database::COLUMNS
                                } else {
                                    db.request.column.saturating_sub(database::COLUMNS)
                                };
                                db.request.sort = None;
                            } else {
                                db.request.offset = if next {
                                    offset + database::ROWS
                                } else {
                                    offset.saturating_sub(database::ROWS)
                                };
                            }
                            db.load(cx)
                        }))
                    }),
            );
        }
        panel.child(bottom)
    }
}

impl Browser {
    fn database_schema(&self, panel: Div, data: Arc<Page>, cx: &Context<Self>) -> Div {
        let schema = data.schema.as_ref().unwrap();
        let cols = schema.fields.len();
        let keys = schema.links.len();
        let indexes = schema.indexes.len();
        let total = cols + keys + indexes;
        let p = palette();
        let summary = [
            (cols, "column", "columns"),
            (keys, "foreign key", "foreign keys"),
            (indexes, "index", "indexes"),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count != 0)
        .map(|(count, singular, plural)| {
            format!("{count} {}", if count == 1 { singular } else { plural })
        })
        .collect::<Vec<_>>()
        .join("  ·  ");
        let definition = data.clone();
        let panel = panel.child(
            row()
                .h(dp(28.))
                .px_2()
                .gap_1()
                .flex_shrink_0()
                .bg(rgb(p.bar))
                .child(small(summary).flex_1().truncate())
                .child(
                    tools::action("sql-copy-create", "Copy SQL", false).on_activate(
                        move |_, _, cx| {
                            if let Some(s) = &definition.schema {
                                cx.write_to_clipboard(ClipboardItem::new_string(s.sql.clone()));
                            }
                        },
                    ),
                ),
        );
        let view = cx.weak_entity();
        let list = uniform_list("sqlite-structure", total, move |range, _, _| {
            let schema = data.schema.as_ref().unwrap();
            range
                .map(|i| {
                    let ((name, info), symbol, link) = if i < cols {
                        (&schema.fields[i], "columns-2", None)
                    } else if i < cols + keys {
                        let link = &schema.links[i - cols];
                        (
                            link,
                            "link",
                            data.tables
                                .iter()
                                .position(|t| t.eq_ignore_ascii_case(&link.0)),
                        )
                    } else {
                        (&schema.indexes[i - cols - keys], "layers", None)
                    };
                    let value = name.clone();
                    let tooltip = format!("{name}  ·  {info}");
                    let view = view.clone();
                    row()
                        .id(("db-field", i))
                        .w_full()
                        .h(dp(26.))
                        .border_b_1()
                        .border_color(rgb(p.row_line))
                        .px_2()
                        .gap_2()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(p.hover)))
                        .child(icon(
                            symbol,
                            14.,
                            if link.is_some() { p.accent } else { p.soft },
                        ))
                        .child(div().flex_1().truncate().child(name.clone()))
                        .child(small(info.clone()).w(relative(0.55)).truncate())
                        .tooltip(move |w, cx| {
                            gpui::component::tooltip::Tooltip::new(tooltip.clone()).build(w, cx)
                        })
                        .on_activate(move |_, _, cx| {
                            if let Some(j) = link {
                                let _ = view.update(cx, |s, cx| s.choose_table(j, cx));
                            } else {
                                cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                            }
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.database.scroll)
        .size_full();
        panel.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(self.list_view(Surface::Database, &self.database.scroll, list, cx))
                .child(Scrollbar::vertical(&self.database.scroll)),
        )
    }
}
