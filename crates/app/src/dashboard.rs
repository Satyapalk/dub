//! Browse dashboard: category tabs, paginated cover grid, title search.

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, FontWeight, IntoElement,
    SharedString, Window,
};

use ai_dub_core::config::AppConfig;
use ai_dub_downloader::helper::{search, NodeSearchItem};
use ai_dub_downloader::site::browse;
use ai_dub_downloader::{BrowsePage, CONTENT_TABS};

use crate::app::{cover_tile, meta_pill, search_cover_key, series_cover_key, AiDubApp};
use crate::input::TextInput;
use crate::theme::*;

#[derive(Clone, Debug)]
pub struct SearchResults {
    pub query: String,
    pub items: Vec<NodeSearchItem>,
}

pub struct DashboardState {
    pub tab: usize,
    pub page: u32,
    pub data: Option<BrowsePage>,
    pub loading: bool,
    pub error: Option<String>,
    pub page_gen: u64,
    pub search_input: Entity<TextInput>,
    pub search_query: String,
    pub search_results: Option<SearchResults>,
    pub search_loading: bool,
    pub search_error: Option<String>,
    pub search_gen: u64,
}

impl DashboardState {
    pub fn new(_cfg: &AppConfig, cx: &mut Context<AiDubApp>) -> Self {
        let search_input = cx.new(|cx| TextInput::new(cx, "search-input", "Search titles, e.g. 持械入宋", "", false));
        Self {
            tab: 0,
            page: 1,
            data: None,
            loading: false,
            error: None,
            page_gen: 0,
            search_input,
            search_query: String::new(),
            search_results: None,
            search_loading: false,
            search_error: None,
            search_gen: 0,
        }
    }

    pub fn search_active(&self) -> bool {
        !self.search_query.trim().is_empty() || self.search_loading || self.search_error.is_some()
    }
}

fn pill(text: impl Into<SharedString>, fg: u32, bg: u32, border: u32) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .h(px(22.))
        .px_2()
        .rounded_md()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .font_family("JetBrains Mono")
        .text_size(px(10.5))
        .whitespace_nowrap()
        .child(text.into())
}

impl AiDubApp {
    /// Fetch the current tab/page from the category API.
    pub fn load_page(&mut self, cx: &mut Context<Self>) {
        self.dashboard.page_gen += 1;
        let gen = self.dashboard.page_gen;
        self.dashboard.loading = true;
        self.dashboard.error = None;
        let ct = CONTENT_TABS
            .get(self.dashboard.tab)
            .map(|t| t.content_type)
            .unwrap_or("0")
            .to_string();
        let page = self.dashboard.page.max(1);
        self.dashboard.page = page;
        let http = self.http.clone();
        cx.notify();
        self.spawn_task(
            cx,
            async move { browse(&http, &ct, page).await },
            move |this, res, cx| {
                if this.dashboard.page_gen != gen {
                    return;
                }
                this.dashboard.loading = false;
                match res {
                    Ok(page_data) => {
                        for item in &page_data.items {
                            let key = series_cover_key(&item.series_id);
                            let url = item.series_cover.clone();
                            this.ensure_cover(&key, &url, cx);
                        }
                        this.dashboard.data = Some(page_data);
                    }
                    Err(err) => {
                        this.dashboard.data = None;
                        this.dashboard.error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            },
        );
    }

    /// Run a title search through the openhongguo helper.
    pub fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.dashboard.search_input.read(cx).value().trim().to_string();
        if query.is_empty() {
            self.dashboard.search_gen += 1;
            self.dashboard.search_query.clear();
            self.dashboard.search_results = None;
            self.dashboard.search_error = None;
            self.dashboard.search_loading = false;
            cx.notify();
            return;
        }
        self.dashboard.search_gen += 1;
        let gen = self.dashboard.search_gen;
        self.dashboard.search_loading = true;
        self.dashboard.search_error = None;
        self.dashboard.search_results = None;
        self.dashboard.search_query = query.clone();

        let cfg = self.cfg.clone();
        let args_dir = AppConfig::home().join("state").join("args");
        let _ = std::fs::create_dir_all(&args_dir);
        let profile = AppConfig::home().join("state").join("openhongguo.json");
        cx.notify();
        self.spawn_task(
            cx,
            async move {
                search(&cfg, &args_dir, &profile, &query, 30, |_, _| {}).await
            },
            move |this, res, cx| {
                if this.dashboard.search_gen != gen {
                    return;
                }
                this.dashboard.search_loading = false;
                match res {
                    Ok(items) => {
                        for it in &items {
                            let key = search_cover_key(&it.id);
                            let url = it.cover_url.clone();
                            this.ensure_cover(&key, &url, cx);
                        }
                        this.dashboard.search_results = Some(SearchResults {
                            query: this.dashboard.search_query.clone(),
                            items,
                        });
                    }
                    Err(err) => {
                        this.dashboard.search_error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            },
        );
    }

    pub fn clear_search(&mut self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.dashboard.search_gen += 1;
        self.dashboard.search_query.clear();
        self.dashboard.search_results = None;
        self.dashboard.search_error = None;
        self.dashboard.search_loading = false;
        self.dashboard
            .search_input
            .update(cx, |input, cx| input.set_value("", cx));
        cx.notify();
    }

    pub fn render_dashboard(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_dashboard_inner(cx)
    }

    fn render_dashboard_inner(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // --- header -----------------------------------------------------------------------
        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(24.))
                            .text_color(rgb(WHITE))
                            .child("Browse short dramas"),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(13.))
                            .text_color(rgb(MUTED))
                            .child("Live catalog from hongguoduanju.com. Open a series to see every episode, its cover art and which episodes sit inside the public window."),
                    ),
            );

        // --- search bar -------------------------------------------------------------------
        let search_active = self.dashboard.search_active();
        let mut search_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().max_w(px(560.)).child(self.dashboard.search_input.clone()))
            .child(
                btn_primary("dash-search-btn")
                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.run_search(cx)))
                    .child(if self.dashboard.search_loading { "Searching…" } else { "Search" }),
            );
        if search_active {
            search_row = search_row.child(
                btn_ghost("dash-search-clear")
                    .on_click(cx.listener(Self::clear_search))
                    .child("Clear"),
            );
        }
        body = body.child(
            card().p_4().gap_2().child(search_row).child(
                div()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .child("Titles can be Chinese or English. Press Enter to search. Clear returns to the cover feed."),
            ),
        );

        // --- either search results or the browse feed ---------------------------------------
        if search_active {
            body = body.child(self.render_search_section(cx));
        } else {
            body = body.child(self.render_browse_section(cx));
        }

        div()
            .id("dash-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .px_6()
                    .py_6()
                    .child(body.max_w(px(1280.))),
            )
            .into_any_element()
    }

    fn render_search_section(&mut self, cx: &mut Context<Self>) -> Div {
        let mut section = div().flex().flex_col().gap_4();
        let query = self.dashboard.search_query.clone();
        let count_txt = match &self.dashboard.search_results {
            Some(r) => format!("{} result(s)", r.items.len()),
            None => String::new(),
        };
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .text_color(rgb(BODY))
                        .child(format!("Results for “{query}”")),
                )
                .child(mono(count_txt, 11., MUTED))
                .child(div().flex_1())
                .child(
                    btn_small_secondary("search-back-feed")
                        .on_click(cx.listener(Self::clear_search))
                        .child("← Back to feed"),
                ),
        );

        if self.dashboard.search_loading {
            section = section.child(
                card().p_6().items_center().gap_2().child(
                    div()
                        .font_family("Inter")
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child("Searching hongguoduanju.com…"),
                ),
            );
            return section;
        }
        if let Some(err) = &self.dashboard.search_error {
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(ERROR_BG))
                    .border_1()
                    .border_color(rgb(0x7F1D1D))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .text_color(rgb(0xFCA5A5))
                            .child("Search failed"),
                    )
                    .child(mono(err.clone(), 11., 0xFECACA))
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.5))
                            .text_color(rgb(0xFCA5A5))
                            .child("Search uses the openhongguo Node helper. Make sure the runtime is installed (Setup) and try again, or browse the feed instead."),
                    ),
            );
            return section;
        }
        let Some(results) = self.dashboard.search_results.clone() else {
            return section;
        };
        if results.items.is_empty() {
            section = section.child(
                card().p_6().items_center().gap_2().child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .text_color(rgb(BODY))
                        .child(format!("No series matched “{}”", results.query)),
                ).child(
                    div()
                        .font_family("Inter")
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("Try a shorter title or the Chinese name."),
                ),
            );
            return section;
        }
        let mut grid = div().flex().flex_row().flex_wrap().gap_4();
        for (idx, item) in results.items.iter().enumerate() {
            let key = search_cover_key(&item.id);
            let path = self.cover_path(&key);
            let sid = item.id.clone();
            let title = if item.title.trim().is_empty() {
                format!("Series {}", item.id)
            } else {
                item.title.clone()
            };
            let placeholder = title.chars().next().unwrap_or('?').to_string();
            let card = div()
                .id(("search-card", idx))
                .w(px(192.))
                .flex()
                .flex_col()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.open_series(&sid, cx);
                }))
                .child(cover_tile(path, 192., 256., placeholder))
                .child(
                    div()
                        .h(px(38.))
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(rgb(BODY))
                        .child(title)
                        .line_clamp(2),
                )
                .child(
                    div().flex().flex_row().gap_1().items_center().child(meta_pill(format!(
                        "{} eps",
                        item.episode_count
                    ))),
                )
                .child(
                    div()
                        .h(px(34.))
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(rgb(MUTED))
                        .child(item.description.clone())
                        .line_clamp(2),
                );
            grid = grid.child(card);
        }
        section = section.child(grid);
        section
    }

    fn render_browse_section(&mut self, cx: &mut Context<Self>) -> Div {
        let mut section = div().flex().flex_col().gap_4();

        // Tabs
        let active_tab = self.dashboard.tab;
        let tabs = div().flex().flex_row().flex_wrap().items_center().gap_2();
        let tabs = CONTENT_TABS.iter().enumerate().fold(tabs, |acc, (idx, tab)| {
            acc.child(
                chip(("dash-tab", idx), tab.label, idx == active_tab).on_click(cx.listener(
                    move |this, _: &ClickEvent, _w, cx| {
                        if this.dashboard.tab == idx {
                            return;
                        }
                        this.dashboard.tab = idx;
                        this.dashboard.page = 1;
                        this.dashboard.data = None;
                        this.load_page(cx);
                    },
                )),
            )
        });
        section = section.child(tabs);

        // Info + pagination row
        let data = self.dashboard.data.clone();
        let info_text = match &data {
            Some(d) => {
                let total = if d.total > 0 {
                    format!("{} series", d.total)
                } else {
                    format!("{} on this page", d.items.len())
                };
                format!("{total} · page {}", d.page_num.max(self.dashboard.page))
            }
            None => String::new(),
        };
        let has_prev = self.dashboard.page > 1;
        let has_next = data.as_ref().map(|d| d.has_more).unwrap_or(false);
        let page = self.dashboard.page;
        let mut nav_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(mono(info_text, 11., MUTED))
            .child(div().flex_1());
        if !self.dashboard.loading && data.is_some() {
            nav_row = nav_row
                .child(
                    btn_small_secondary("dash-prev-top")
                        .opacity(if has_prev { 1.0 } else { 0.4 })
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if this.dashboard.page > 1 && !this.dashboard.loading {
                                this.dashboard.page -= 1;
                                this.load_page(cx);
                            }
                        }))
                        .child("← Prev"),
                )
                .child(mono(format!("{page:>2}"), 11.5, BODY))
                .child(
                    btn_small_secondary("dash-next-top")
                        .opacity(if has_next { 1.0 } else { 0.4 })
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if !this.dashboard.loading
                                && this.dashboard.data.as_ref().map(|d| d.has_more).unwrap_or(false)
                            {
                                this.dashboard.page += 1;
                                this.load_page(cx);
                            }
                        }))
                        .child("Next →"),
                );
        }
        section = section.child(nav_row);

        // Error
        if let Some(err) = &self.dashboard.error {
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .rounded_lg()
                    .bg(rgb(ERROR_BG))
                    .border_1()
                    .border_color(rgb(0x7F1D1D))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.))
                            .text_color(rgb(0xFCA5A5))
                            .child("Could not load the catalog"),
                    )
                    .child(mono(err.clone(), 11., 0xFECACA))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                btn_small_secondary("dash-retry")
                                    .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| this.load_page(cx)))
                                    .child("Retry"),
                            ),
                    ),
            );
        }

        // Grid
        if data.is_none() && self.dashboard.loading {
            let mut skeletons = div().flex().flex_row().flex_wrap().gap_4();
            for i in 0..12 {
                skeletons = skeletons.child(
                    div()
                        .w(px(192.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(cover_tile(None, 192., 256., "…"))
                        .child(div().h(px(14.)).w_full().rounded_md().bg(rgb(SURFACE)))
                        .child(div().h(px(14.)).w(px(110.)).rounded_md().bg(rgb(SURFACE)))
                        .child(div().h(px(22.)).w(px(74.)).rounded_md().bg(rgb(BG_DEEP))),
                );
                let _ = i;
            }
            section = section.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(mono("Loading catalog from hongguoduanju.com…", 11.5, MUTED))
                    .child(skeletons),
            );
            return section;
        }

        let Some(d) = data else {
            return section;
        };
        if d.items.is_empty() {
            section = section.child(
                card().p_6().items_center().gap_2().child(
                    div()
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .text_color(rgb(BODY))
                        .child("No series in this tab yet"),
                ).child(
                    div()
                        .font_family("Inter")
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child("Try another category tab above."),
                ),
            );
            return section;
        }

        let mut grid = div().flex().flex_row().flex_wrap().gap_4();
        for (idx, item) in d.items.iter().enumerate() {
            let key = series_cover_key(&item.series_id);
            let path = self.cover_path(&key);
            let sid = item.series_id.clone();
            let title = if item.series_name.trim().is_empty() {
                format!("Series {}", item.series_id)
            } else {
                item.series_name.clone()
            };
            let placeholder = title.chars().next().unwrap_or('?').to_string();
            let mut card_el = div()
                .id(("browse-card", idx))
                .w(px(192.))
                .flex()
                .flex_col()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(cx.listener(move |this, _: &ClickEvent, _w, cx| {
                    this.open_series(&sid, cx);
                }))
                .child(cover_tile(path, 192., 256., placeholder))
                .child(
                    div()
                        .h(px(38.))
                        .font_family("Inter")
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(rgb(BODY))
                        .child(title)
                        .line_clamp(2),
                );
            let mut meta = div().flex().flex_row().items_center().gap_1();
            if item.episode_cnt > 0 {
                meta = meta.child(meta_pill(format!("{} eps", item.episode_cnt)));
            }
            if item.accessible_episode_cnt > 0 {
                meta = meta.child(pill(
                    format!("{} free", item.accessible_episode_cnt),
                    0xA5F3FC,
                    PRIMARY_BG,
                    PRIMARY_DARK,
                ));
            }
            if item.rating > 0.0 {
                meta = meta.child(pill(
                    format!("★ {:.1}", item.rating),
                    0xFDE68A,
                    0x3A2E0A,
                    0x78540F,
                ));
            }
            card_el = card_el.child(meta);
            let intro = if item.series_intro.trim().is_empty() {
                item.tags.join(" · ")
            } else {
                item.series_intro.clone()
            };
            card_el = card_el.child(
                div()
                    .h(px(34.))
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(rgb(MUTED))
                    .child(intro)
                    .line_clamp(2),
            );
            grid = grid.child(card_el);
        }
        section = section.child(grid);

        // Bottom pagination
        let has_prev = self.dashboard.page > 1;
        let has_next = d.has_more;
        let page_num = d.page_num.max(self.dashboard.page);
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap_4()
                .py_2()
                .child(
                    btn_secondary("dash-prev")
                        .opacity(if has_prev && !self.dashboard.loading { 1.0 } else { 0.45 })
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if this.dashboard.page > 1 && !this.dashboard.loading {
                                this.dashboard.page -= 1;
                                this.load_page(cx);
                            }
                        }))
                        .child("← Previous"),
                )
                .child(mono(format!("Page {page_num}"), 12., BODY))
                .child(
                    btn_secondary("dash-next")
                        .opacity(if has_next && !self.dashboard.loading { 1.0 } else { 0.45 })
                        .on_click(cx.listener(|this, _: &ClickEvent, _w, cx| {
                            if !this.dashboard.loading
                                && this.dashboard.data.as_ref().map(|d| d.has_more).unwrap_or(false)
                            {
                                this.dashboard.page += 1;
                                this.load_page(cx);
                            }
                        }))
                        .child("Next →"),
                ),
        );
        section
    }
}
