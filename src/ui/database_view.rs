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
    copied: Option<(usize, usize)>,
}
impl Database {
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
        let task = cx
            .background_executor()
            .spawn(async move { database::read(&path, &request, move || live.strong_count() > 0) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |s, cx| {
                if ticket.strong_count() == 0 {
                    return;
                }
                let db = &mut s.database;
                db.pending = false;
                db.error.clear();
                match result {
                    Ok(p) => {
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
                    .on_click(cx.listener(|s, _, _, cx| {
                        let db = &mut s.database;
                        db.picker = !db.picker;
                        db.scroll = UniformListScrollHandle::new();
                        cx.notify()
                    })),
            );
        } else {
            top = top.child(small("SQLite").flex_1())
        }
        if db.pending {
            top = top.child(small("Reading…"))
        }
        top = top.child(
            button("refresh-db")
                .child(icon("refresh-cw", 15., p.soft))
                .on_click(cx.listener(|s, _, _, cx| {
                    let db = &mut s.database;
                    db.request = Default::default();
                    db.first = 0;
                    db.load(cx)
                })),
        );
        let mut panel = panel.child(top);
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
                        .on_click(cx.listener(move |s, _, _, cx| {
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
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |s, cx| {
                                    let db = &mut s.database;
                                    db.first = 0;
                                    db.request = Request {
                                        table: i,
                                        ..Default::default()
                                    };
                                    db.load(cx);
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
                                .on_click(move |_, _, cx| {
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
                        d.on_click(cx.listener(move |s, _, _, cx| {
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
