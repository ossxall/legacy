use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use eframe::egui::{self, Color32, RichText};
use tokio::sync::watch;

use crate::{
    app_log::{AppLogger, LogLevel, format_elapsed},
    charts::{
        self, Chart, ChartKind, IndicatorSnapshot, IndicatorWorkerConfig, spawn_indicator_worker,
    },
    config::UiConfig,
    market::{
        CalculationWorkerConfig, ChartDataRequest, ChartSnapshot, DEFAULT_HISTORY_LIMIT, FeedKey,
        FeedStatus, format_exact_decimal, format_numeric_price, spawn_calculation_worker,
    },
    network::{NetworkCommand, NetworkRuntime},
    symbol_catalog::{CatalogLoadStatus, CatalogStatus, SymbolCatalog},
    theme::{self, BACKGROUND, LIME, MUTED, PANEL, TEXT},
};

struct ChartTab {
    feed_id: u64,
    key: FeedKey,
    price_tick_size: Option<String>,
    /// This tab's chart windows and their initial display order.
    charts: ChartLayout,
    active_chart_page: usize,
    requested_history: u64,
    _calculation_tx: mpsc::Sender<crate::market::CalculationInput>,
    bar_close_rx: mpsc::Receiver<u64>,
    pending_bar_close_timestamps_ms: BTreeSet<u64>,
    last_bell_timestamp_ms: Option<u64>,
    countdown_zero_timestamp_ms: Option<u64>,
    snapshot_rx: watch::Receiver<Arc<ChartSnapshot>>,
    indicator_rx: watch::Receiver<Arc<IndicatorSnapshot>>,
    indicator_plan_tx: watch::Sender<Arc<[Chart]>>,
    indicator_signal_tx: mpsc::SyncSender<()>,
}

type ChartLayout = Vec<Chart>;

#[derive(Default)]
struct SymbolFilterCache {
    source: String,
    query: String,
    symbols: Option<Arc<[String]>>,
    matching_indices: Option<Arc<[usize]>>,
}

impl SymbolFilterCache {
    fn matching_indices(
        &mut self,
        source: &str,
        symbols: Arc<[String]>,
        query: &str,
    ) -> Arc<[usize]> {
        let same_symbols = self
            .symbols
            .as_ref()
            .is_some_and(|cached| Arc::ptr_eq(cached, &symbols));
        if self.source != source || self.query != query || !same_symbols {
            self.source = source.to_owned();
            self.query = query.to_owned();
            self.symbols = Some(symbols.clone());
            self.matching_indices = Some(
                symbols
                    .iter()
                    .enumerate()
                    .filter(|(_, symbol)| contains_ascii_case_insensitive(symbol, query))
                    .map(|(index, _)| index)
                    .collect::<Vec<_>>()
                    .into(),
            );
        }

        self.matching_indices
            .as_ref()
            .expect("symbol matches are populated with the cache key")
            .clone()
    }

    fn clear(&mut self) {
        self.source.clear();
        self.query.clear();
        self.symbols = None;
        self.matching_indices = None;
    }
}

const CHARTS_PER_PAGE: usize = 4;
const CHARTS_ON_FIRST_PAGE: usize = 2;
const MAIN_TO_SQUEEZE_HEIGHT_RATIO: f32 = 2.0;
const CHART_AREA_RESIZE_THRESHOLD: f32 = 0.1;
const CHART_AREA_RESIZE_DEBOUNCE: Duration = Duration::from_millis(150);
const MAX_CHART_PAGES: usize = 3;
const MAX_CHARTS: usize = 8;
const TWELVEDATA_SOURCE: (&str, &str) = ("Twelve Data", "twelvedata");
const INTRADAY_PRESET_TIMEFRAMES: [&str; 5] = ["1d", "4h", "30m", "5m", "1m"];
const TIMEFRAME_OPTIONS: [&str; 14] = [
    "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1d", "3d", "1w",
];

fn choices_for_source<'a>(source: &str, catalog: &'a SymbolCatalog) -> &'a [String] {
    catalog
        .for_source(source)
        .map(|source_catalog| source_catalog.symbols.as_ref())
        .unwrap_or_default()
}

fn choice_label(source: &str, catalog: &SymbolCatalog, symbol: &str) -> String {
    catalog
        .for_source(source)
        .map(|source_catalog| source_catalog.choice_label(symbol))
        .unwrap_or_else(|| symbol.to_owned())
}

fn contains_ascii_case_insensitive(value: &str, query: &str) -> bool {
    query.is_empty()
        || value
            .as_bytes()
            .windows(query.len())
            .any(|candidate| candidate.eq_ignore_ascii_case(query.as_bytes()))
}

fn catalog_status_message(_source: &str, status: CatalogStatus) -> &'static str {
    match status {
        CatalogStatus::Loading => "Querying symbols catalog…",
        CatalogStatus::Ready => "Symbols catalog available",
        CatalogStatus::Stale => "No connection; using the last loaded catalog",
        CatalogStatus::Empty => "The symbols catalog is empty",
        CatalogStatus::Unavailable => "Catalog unavailable; check UI_SYMBOLS_URL and symbols",
    }
}

fn source_label(source: &str) -> String {
    match source {
        "binance-futures" => "Binance Futures".to_owned(),
        "binance-spot" => "Binance Spot".to_owned(),
        "twelvedata" => TWELVEDATA_SOURCE.0.to_owned(),
        _ => source.to_owned(),
    }
}

fn source_options(catalog: &SymbolCatalog) -> Vec<(String, String)> {
    let sources = if catalog.load_status == CatalogLoadStatus::Loading {
        vec!["binance-futures".to_owned(), "binance-spot".to_owned()]
    } else {
        catalog.source_ids().map(str::to_owned).collect()
    };
    let mut options = sources
        .into_iter()
        .filter_map(|source| {
            let label = match source.as_str() {
                // These are the catalog sources with a matching live feed.
                "binance-futures" | "binance-spot" => source_label(&source),
                _ => return None,
            };
            Some((label, source))
        })
        .collect::<Vec<_>>();
    options.push((
        TWELVEDATA_SOURCE.0.to_owned(),
        TWELVEDATA_SOURCE.1.to_owned(),
    ));
    options
}

fn timeframe_label(timeframe: &str) -> &str {
    match timeframe {
        "1d" => "1D",
        _ => timeframe,
    }
}

fn feed_key_from_catalog(
    catalog: &SymbolCatalog,
    source: String,
    symbol: String,
    timeframe: String,
) -> FeedKey {
    let metadata = catalog
        .for_source(&source)
        .and_then(|source_catalog| source_catalog.record_for_choice(&symbol));
    FeedKey {
        source,
        symbol,
        timeframe,
        symbol_metadata: metadata
            .and_then(|record| record.raw_payload.as_ref())
            .map(serde_json::Value::to_string),
    }
}

fn price_tick_size_from_catalog(
    catalog: &SymbolCatalog,
    source: &str,
    symbol: &str,
) -> Option<String> {
    catalog
        .for_source(source)?
        .record_for_choice(symbol)?
        .price_tick_size
        .clone()
}

pub struct ChartApp {
    tabs: Vec<ChartTab>,
    active_tab: usize,
    next_feed_id: u64,
    next_chart_id: u64,
    active_feed_id: Arc<AtomicU64>,
    network: NetworkRuntime,
    egui_ctx: egui::Context,
    logger: AppLogger,
    bar_close_audio: crate::bar_close_audio::BarCloseAudioController,
    logs_open: bool,
    info_bar_visible: bool,
    chart_layout_revision: u64,
    chart_area_size: Option<egui::Vec2>,
    chart_area_resize_last_change: Option<f64>,
    stop_loss_open: bool,
    stop_loss_percent: u32,
    stop_loss_copied_price: Option<String>,
    initial_setup_open: bool,
    initial_source: String,
    initial_symbol: String,
    initial_symbol_filter: String,
    add_symbol_filter: String,
    initial_symbol_filter_cache: SymbolFilterCache,
    add_symbol_filter_cache: SymbolFilterCache,
    initial_timeframe: String,
    symbol_catalog: SymbolCatalog,
}

#[derive(Clone, Copy)]
enum TabAction {
    AddChart { feed_id: u64, kind: ChartKind },
    RemoveChart { feed_id: u64, chart_id: u64 },
    SetChartPage { feed_id: u64, page: usize },
    LoadMoreHistory,
    OpenStopLoss { feed_id: u64 },
}

#[derive(Clone, Copy)]
enum InitialLoadChoice {
    SingleChart,
    IntradayPreset,
}

impl ChartApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: UiConfig) -> Self {
        theme::set_green_dark_theme(&cc.egui_ctx);
        let logger = AppLogger::new(cc.egui_ctx.clone());
        logger.info(None, "Application started");
        let network = NetworkRuntime::new(logger.clone(), &config, cc.egui_ctx.clone());
        let symbol_catalog = network.symbol_catalog.borrow().clone();

        Self {
            tabs: Vec::new(),
            active_tab: 0,
            next_feed_id: 1,
            next_chart_id: 1,
            active_feed_id: Arc::new(AtomicU64::new(0)),
            network,
            egui_ctx: cc.egui_ctx.clone(),
            logger,
            bar_close_audio: crate::bar_close_audio::BarCloseAudioController::default(),
            logs_open: false,
            info_bar_visible: false,
            chart_layout_revision: 0,
            chart_area_size: None,
            chart_area_resize_last_change: None,
            stop_loss_open: false,
            stop_loss_percent: 1,
            stop_loss_copied_price: None,
            initial_setup_open: true,
            initial_source: "binance-futures".to_string(),
            initial_symbol: config.symbol,
            initial_symbol_filter: String::new(),
            add_symbol_filter: String::new(),
            initial_symbol_filter_cache: SymbolFilterCache::default(),
            add_symbol_filter_cache: SymbolFilterCache::default(),
            initial_timeframe: "1m".to_string(),
            symbol_catalog,
        }
    }

    fn sync_symbol_catalog(&mut self) {
        if !matches!(self.network.symbol_catalog.has_changed(), Ok(true)) {
            return;
        }
        let catalog = self.network.symbol_catalog.borrow_and_update().clone();

        self.symbol_catalog = catalog;
        self.initial_symbol_filter_cache.clear();
        self.add_symbol_filter_cache.clear();
        let options = source_options(&self.symbol_catalog);
        if !options
            .iter()
            .any(|(_, source)| source == &self.initial_source)
            && let Some((_, source)) = options.first()
        {
            let previous_source = std::mem::replace(&mut self.initial_source, source.clone());
            self.initial_symbol.clear();
            self.initial_symbol_filter.clear();
            self.logger.info(
                None,
                format!(
                    "Initial source {previous_source} is no longer available in /symbols; selected {source}"
                ),
            );
        }
        let symbols = choices_for_source(&self.initial_source, &self.symbol_catalog);
        if symbols.is_empty() {
            return;
        }

        if symbols.iter().any(|symbol| symbol == &self.initial_symbol) {
            return;
        }

        if let Some(symbol) = symbols.first() {
            let previous = std::mem::replace(&mut self.initial_symbol, symbol.clone());
            self.logger.info(
                None,
                format!(
                    "Initial symbol {previous} is not in the {} catalog; selected {symbol}",
                    self.initial_source
                ),
            );
        }
    }

    fn show_tabs(&mut self, ui: &mut egui::Ui) {
        let mut activate_tab = None;
        let mut close_tab = None;
        let mut add_tab = None;
        let mut toggle_info_bar = false;
        let symbol_catalog = self.symbol_catalog.clone();

        egui::Frame::new()
            .fill(PANEL)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let add_menu_text = RichText::new("+")
                        .size(theme::TEXT_BASE)
                        .strong()
                        .color(LIME);
                    ui.menu_button(add_menu_text, |ui| {
                        ui.set_min_width(150.0);
                        for (label, source) in source_options(&symbol_catalog) {
                            egui::containers::menu::SubMenuButton::new(&label)
                                .config(
                                    egui::containers::menu::MenuConfig::new().close_behavior(
                                        egui::PopupCloseBehavior::CloseOnClickOutside,
                                    ),
                                )
                                .ui(ui, |ui| {
                                    ui.set_min_width(240.0);
                                    let symbols =
                                        choices_for_source(source.as_str(), &symbol_catalog);
                                    if symbols.is_empty() {
                                        let status =
                                            symbol_catalog.status_for_source(source.as_str());
                                        ui.label(
                                            RichText::new(catalog_status_message(
                                                source.as_str(),
                                                status,
                                            ))
                                            .small()
                                            .color(MUTED),
                                        );
                                        return;
                                    }
                                    ui.label(
                                        RichText::new(format!("{} symbols", symbols.len()))
                                            .small()
                                            .color(MUTED),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.add_symbol_filter)
                                            .desired_width(220.0)
                                            .hint_text("Filter symbol"),
                                    );
                                    let query = self.add_symbol_filter.trim().to_owned();
                                    let matching_indices = if query.is_empty() {
                                        self.add_symbol_filter_cache.clear();
                                        None
                                    } else {
                                        let symbol_list = symbol_catalog
                                            .for_source(source.as_str())
                                            .map(|source_catalog| source_catalog.symbols.clone())
                                            .unwrap_or_else(|| Arc::from([]));
                                        Some(self.add_symbol_filter_cache.matching_indices(
                                            source.as_str(),
                                            symbol_list,
                                            &query,
                                        ))
                                    };
                                    let row_count =
                                        matching_indices
                                            .as_ref()
                                            .map_or(symbols.len(), |indices| indices.len());
                                    let row_height = ui.spacing().interact_size.y;
                                    egui::ScrollArea::vertical().max_height(340.0).show_rows(
                                        ui,
                                        row_height,
                                        row_count,
                                        |ui, row_range| {
                                            for row in row_range {
                                                let index = matching_indices
                                                    .as_ref()
                                                    .map_or(row, |indices| indices[row]);
                                                let symbol = &symbols[index];
                                                let label = choice_label(
                                                    source.as_str(),
                                                    &symbol_catalog,
                                                    symbol,
                                                );
                                                ui.menu_button(label, |ui| {
                                                    for timeframe in TIMEFRAME_OPTIONS {
                                                        if ui
                                                            .button(timeframe_label(timeframe))
                                                            .clicked()
                                                        {
                                                            add_tab = Some((
                                                                source.clone(),
                                                                symbol.clone(),
                                                                timeframe.to_string(),
                                                            ));
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                            }
                                        },
                                    );
                                    if row_count == 0 {
                                        ui.label(RichText::new("No matches").small().color(MUTED));
                                    }
                                });
                        }
                    })
                    .response
                    .on_hover_text("Add source, symbol, and timeframe");
                    if ui
                        .selectable_label(
                            self.info_bar_visible,
                            RichText::new("Info").size(theme::TEXT_BASE),
                        )
                        .on_hover_text("Show or hide the information bar")
                        .clicked()
                    {
                        toggle_info_bar = true;
                    }
                    if ui
                        .button(RichText::new("Logs").size(theme::TEXT_BASE))
                        .on_hover_text("Status and logs")
                        .clicked()
                    {
                        self.logs_open = true;
                        self.logger.set_dialog_open(true);
                    }

                    egui::ScrollArea::horizontal()
                        .id_salt("chart-tabs-scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (index, tab) in self.tabs.iter().enumerate() {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    let display_symbol = choice_label(
                                        &tab.key.source,
                                        &symbol_catalog,
                                        &tab.key.symbol,
                                    );
                                    if ui
                                        .selectable_label(
                                            self.active_tab == index,
                                            RichText::new(format!(
                                                "{} · {}  {}",
                                                tab.key.source,
                                                display_symbol,
                                                timeframe_label(&tab.key.timeframe)
                                            ))
                                            .size(theme::TEXT_BASE)
                                            .strong(),
                                        )
                                        .clicked()
                                    {
                                        activate_tab = Some(index);
                                    }

                                    if ui
                                        .button(RichText::new("×").size(theme::TEXT_BASE))
                                        .on_hover_text("Close tab")
                                        .clicked()
                                    {
                                        close_tab = Some(index);
                                    }
                                }
                            });
                        });
                });
            });

        if toggle_info_bar {
            self.info_bar_visible = !self.info_bar_visible;
            self.chart_layout_revision = self.chart_layout_revision.wrapping_add(1);
            let feed = self
                .tabs
                .get(self.active_tab)
                .map(|tab| feed_label(&tab.key));
            let message = if self.info_bar_visible {
                "Information bar enabled"
            } else {
                "Information bar hidden to expand the chart area"
            };
            self.logger.info(feed, message);
        }

        if let Some(index) = close_tab {
            self.close_tab(index);
        } else if let Some((source, symbol, timeframe)) = add_tab {
            if let Some(index) = self.tabs.iter().position(|tab| {
                tab.key.source == source
                    && tab.key.symbol == symbol
                    && tab.key.timeframe == timeframe
            }) {
                self.activate_tab(index);
            } else {
                self.open_tab(source, symbol, timeframe);
            }
        } else if let Some(index) = activate_tab {
            self.activate_tab(index);
        }
    }

    fn open_tab(&mut self, source: String, symbol: String, timeframe: String) {
        let feed_id = self.next_feed_id;
        self.next_feed_id += 1;
        let price_tick_size = price_tick_size_from_catalog(&self.symbol_catalog, &source, &symbol);
        let key = self.make_feed_key(source, symbol, timeframe);
        let chart_layout = ChartKind::DEFAULT
            .into_iter()
            .map(|kind| self.new_chart(kind))
            .collect::<Vec<_>>();
        let requests = Self::chart_requests(&chart_layout, DEFAULT_HISTORY_LIMIT);
        let requested_history = requests
            .iter()
            .map(|request| request.history_limit)
            .max()
            .unwrap_or(DEFAULT_HISTORY_LIMIT);
        let subscribe_live = requests.iter().any(|request| request.live);

        let (calculation_tx, calculation_rx) = mpsc::channel();
        let (bar_close_tx, bar_close_rx) = mpsc::channel();
        let (snapshot_tx, snapshot_rx) = watch::channel(Arc::new(ChartSnapshot::default()));
        let (indicator_tx, indicator_rx) = watch::channel(Arc::new(IndicatorSnapshot::default()));
        let (indicator_plan_tx, indicator_plan_rx) =
            watch::channel(Self::indicator_plan(&chart_layout));
        let (indicator_signal_tx, indicator_signal_rx) = mpsc::sync_channel(1);

        let _ = self.network.sender.send(NetworkCommand::OpenFeed {
            feed_id,
            key: key.clone(),
            history_limit: requested_history,
            subscribe_live,
            calculation_tx: calculation_tx.clone(),
        });

        spawn_indicator_worker(IndicatorWorkerConfig {
            feed_id,
            snapshot_rx: snapshot_rx.clone(),
            chart_plan_rx: indicator_plan_rx,
            update_rx: indicator_signal_rx,
            indicator_tx,
            egui_ctx: self.egui_ctx.clone(),
            active_feed_id: self.active_feed_id.clone(),
            feed: feed_label(&key),
            logger: self.logger.clone(),
        });

        spawn_calculation_worker(CalculationWorkerConfig {
            feed_id,
            requests,
            receiver: calculation_rx,
            snapshot_tx,
            indicator_update_tx: indicator_signal_tx.clone(),
            network_tx: self.network.sender.clone(),
            egui_ctx: self.egui_ctx.clone(),
            active_feed_id: self.active_feed_id.clone(),
            feed_key: key.clone(),
            logger: self.logger.clone(),
            bar_close_tx,
        });

        self.logger.info(
            Some(feed_label(&key)),
            "Tab opened; requesting history and live subscription",
        );
        self.tabs.push(ChartTab {
            feed_id,
            key,
            price_tick_size,
            charts: chart_layout,
            active_chart_page: 0,
            requested_history,
            _calculation_tx: calculation_tx,
            bar_close_rx,
            pending_bar_close_timestamps_ms: BTreeSet::new(),
            last_bell_timestamp_ms: None,
            countdown_zero_timestamp_ms: None,
            snapshot_rx,
            indicator_rx,
            indicator_plan_tx,
            indicator_signal_tx,
        });
        self.activate_tab(self.tabs.len() - 1);
    }

    fn open_intraday_preset(&mut self, source: String, symbol: String) {
        let first_tab_index = self.tabs.len();
        let first_key = self.make_feed_key(
            source.clone(),
            symbol.clone(),
            INTRADAY_PRESET_TIMEFRAMES[0].to_owned(),
        );
        self.logger.info(
            Some(feed_label(&first_key)),
            "Loading Intraday preset: 1D, 4h, 30m, 5m, 1m",
        );

        for timeframe in INTRADAY_PRESET_TIMEFRAMES {
            self.open_tab(source.clone(), symbol.clone(), timeframe.to_owned());
        }

        self.activate_tab(first_tab_index);
        self.logger.info(
            Some(feed_label(&first_key)),
            "Intraday preset loaded; 1D tab selected",
        );
    }

    fn make_feed_key(&self, source: String, symbol: String, timeframe: String) -> FeedKey {
        feed_key_from_catalog(&self.symbol_catalog, source, symbol, timeframe)
    }

    fn new_chart(&mut self, kind: ChartKind) -> Chart {
        let id = self.next_chart_id;
        self.next_chart_id += 1;
        Chart::new(id, kind)
    }

    fn chart_requests(chart_layout: &ChartLayout, history_limit: u64) -> Vec<ChartDataRequest> {
        chart_layout
            .iter()
            .map(|chart| chart.data_request(history_limit))
            .collect()
    }

    fn indicator_plan(chart_layout: &ChartLayout) -> Arc<[Chart]> {
        chart_layout.clone().into()
    }

    fn update_chart_requests(&self, feed_id: u64) {
        if let Some(tab) = self.tabs.iter().find(|tab| tab.feed_id == feed_id) {
            let requests = Self::chart_requests(&tab.charts, tab.requested_history);
            tab.indicator_plan_tx
                .send_replace(Self::indicator_plan(&tab.charts));
            let _ = tab.indicator_signal_tx.try_send(());
            let _ = tab
                ._calculation_tx
                .send(crate::market::CalculationInput::ChartRequests(requests));
        }
    }

    fn activate_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            let tab_changed = self.active_tab != index;
            if tab_changed {
                let tab = &mut self.tabs[index];
                while tab.bar_close_rx.try_recv().is_ok() {}
                tab.pending_bar_close_timestamps_ms.clear();
                tab.countdown_zero_timestamp_ms = None;
            }
            let page_reset = self.tabs[index].active_chart_page != 0;
            self.tabs[index].active_chart_page = 0;
            self.active_tab = index;
            self.active_feed_id
                .store(self.tabs[index].feed_id, Ordering::Relaxed);

            if tab_changed || page_reset {
                let message = if page_reset {
                    "Tab selected; chart page reset to 1"
                } else {
                    "Tab selected"
                };
                self.logger
                    .info(Some(feed_label(&self.tabs[index].key)), message);
            }
        }
    }

    fn tab_keyboard_action(&mut self, ctx: &egui::Context) {
        if self.tabs.len() < 2
            || self.stop_loss_open
            || self.initial_setup_open
            || ctx.egui_wants_keyboard_input()
        {
            return;
        }

        let active_tab = self.active_tab;
        let tab_count = self.tabs.len();
        let selected_tab = ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                adjacent_tab_index(active_tab, tab_count, egui::Key::ArrowUp)
            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                adjacent_tab_index(active_tab, tab_count, egui::Key::ArrowDown)
            } else {
                None
            }
        });

        if let Some(index) = selected_tab {
            self.activate_tab(index);
        }
    }

    fn update_bar_close_sounds(&mut self, ctx: &egui::Context) {
        let now_ms = unix_time_ms();
        let mut next_close_delay_ms = None;
        let mut closed_bars = Vec::new();
        let mut feeds_to_prepare = Vec::new();
        let active_tab = self.active_tab;

        for (index, tab) in self.tabs.iter_mut().enumerate() {
            tab.countdown_zero_timestamp_ms = None;
            if index != active_tab {
                while tab.bar_close_rx.try_recv().is_ok() {}
                tab.pending_bar_close_timestamps_ms.clear();
                continue;
            }
            while let Ok(timestamp_ms) = tab.bar_close_rx.try_recv() {
                tab.pending_bar_close_timestamps_ms.insert(timestamp_ms);
            }

            let snapshot = tab.snapshot_rx.borrow().clone();
            if let Some(live_bar) = snapshot.bars.last().filter(|bar| !bar.is_final) {
                if bar_close_timestamp_ms(live_bar.timestamp_ms, &tab.key.timeframe)
                    .is_some_and(|close_timestamp_ms| close_timestamp_ms > now_ms)
                {
                    tab.pending_bar_close_timestamps_ms
                        .insert(live_bar.timestamp_ms);
                }
            }

            let mut due_timestamps = Vec::new();
            for timestamp_ms in &tab.pending_bar_close_timestamps_ms {
                let Some(close_timestamp_ms) =
                    bar_close_timestamp_ms(*timestamp_ms, &tab.key.timeframe)
                else {
                    continue;
                };
                let delay_ms = close_timestamp_ms.saturating_sub(now_ms);
                if bar_close_countdown_seconds(*timestamp_ms, &tab.key.timeframe, now_ms) == Some(0)
                {
                    due_timestamps.push(*timestamp_ms);
                } else {
                    next_close_delay_ms = Some(
                        next_close_delay_ms.map_or(delay_ms, |current: u64| current.min(delay_ms)),
                    );
                }
            }

            for timestamp_ms in due_timestamps {
                tab.pending_bar_close_timestamps_ms.remove(&timestamp_ms);
                if tab
                    .last_bell_timestamp_ms
                    .is_none_or(|last| timestamp_ms > last)
                {
                    tab.last_bell_timestamp_ms = Some(timestamp_ms);
                    tab.countdown_zero_timestamp_ms = Some(timestamp_ms);
                    closed_bars.push((tab.feed_id, feed_label(&tab.key)));
                }
            }
            if !tab.pending_bar_close_timestamps_ms.is_empty() {
                feeds_to_prepare.push((tab.feed_id, feed_label(&tab.key)));
            }
        }

        if let Some(delay_ms) = next_close_delay_ms {
            ctx.request_repaint_after(Duration::from_millis(delay_ms));
        }
        for (feed_id, feed) in feeds_to_prepare {
            self.bar_close_audio.prepare(feed_id, &feed, &self.logger);
        }
        for (feed_id, feed) in closed_bars {
            self.bar_close_audio
                .play_close_bell(feed_id, &feed, &self.logger);
        }
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }

        let active_tab_closed = self.active_tab == index;
        let tab = self.tabs.remove(index);
        self.bar_close_audio.remove_feed(tab.feed_id);
        self.logger.info(
            Some(feed_label(&tab.key)),
            "Tab closed; canceling feed and calculation",
        );
        let _ = self.network.sender.send(NetworkCommand::CloseFeed {
            feed_id: tab.feed_id,
        });
        drop(tab);

        if self.tabs.is_empty() {
            self.active_tab = 0;
            self.active_feed_id.store(0, Ordering::Relaxed);
        } else {
            if self.active_tab > index {
                self.active_tab -= 1;
            } else if self.active_tab == index {
                self.active_tab = self.active_tab.min(self.tabs.len() - 1);
            }
            self.active_feed_id
                .store(self.tabs[self.active_tab].feed_id, Ordering::Relaxed);
            if active_tab_closed {
                let active_tab = &mut self.tabs[self.active_tab];
                let page_reset = active_tab.active_chart_page != 0;
                active_tab.active_chart_page = 0;
                while active_tab.bar_close_rx.try_recv().is_ok() {}
                active_tab.pending_bar_close_timestamps_ms.clear();
                active_tab.countdown_zero_timestamp_ms = None;
                if page_reset {
                    self.logger.info(
                        Some(feed_label(&active_tab.key)),
                        "Active tab changed after close; chart page reset to 1",
                    );
                }
            }
        }
    }

    fn add_chart(&mut self, feed_id: u64, kind: ChartKind) {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.feed_id == feed_id) else {
            return;
        };
        if self.tabs[tab_index].charts.len() >= MAX_CHARTS {
            let feed = feed_label(&self.tabs[tab_index].key);
            self.logger.warning(
                Some(feed),
                format!("Cannot add {kind:?}: maximum of {MAX_CHARTS} Charts per tab"),
            );
            return;
        }
        let chart = self.new_chart(kind);
        let feed = {
            let tab = &mut self.tabs[tab_index];
            if !add_chart_to_layout(&mut tab.charts, chart) {
                return;
            }
            tab.active_chart_page = chart_page_for_chart_index(tab.charts.len() - 1);
            feed_label(&tab.key)
        };
        self.update_chart_requests(feed_id);
        self.logger.info(
            Some(feed),
            format!("Chart added to this tab: {kind:?}"),
        );
    }

    fn set_chart_page(&mut self, feed_id: u64, page: usize) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.feed_id == feed_id) else {
            return;
        };
        let page_count = chart_page_count(tab.charts.len());
        let page = page.min(page_count - 1);
        if tab.active_chart_page == page {
            return;
        }
        tab.active_chart_page = page;
        self.logger.info(
            Some(feed_label(&tab.key)),
            format!("Chart page changed to {} / {page_count}", page + 1),
        );
    }

    fn chart_page_keyboard_action(&self, ctx: &egui::Context) -> Option<TabAction> {
        if ctx.egui_wants_keyboard_input() {
            return None;
        }

        let tab = self.tabs.get(self.active_tab)?;
        let page_count = chart_page_count(tab.charts.len());
        let page = tab.active_chart_page;
        let feed_id = tab.feed_id;

        ctx.input_mut(|input| {
            if page > 0 && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) {
                Some(TabAction::SetChartPage {
                    feed_id,
                    page: page - 1,
                })
            } else if page + 1 < page_count
                && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
            {
                Some(TabAction::SetChartPage {
                    feed_id,
                    page: page + 1,
                })
            } else {
                None
            }
        })
    }

    fn load_more_history(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        tab.requested_history = tab
            .requested_history
            .saturating_add(DEFAULT_HISTORY_LIMIT)
            .min(crate::market::MAX_HISTORY_LIMIT);
        self.logger.info(
            Some(feed_label(&tab.key)),
            format!(
                "Requesting up to {} Bars of history",
                tab.requested_history
            ),
        );
        let _ = self.network.sender.send(NetworkCommand::FetchHistory {
            feed_id: tab.feed_id,
            history_limit: tab.requested_history,
        });
    }

    fn remove_chart(&mut self, feed_id: u64, chart_id: u64) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.feed_id == feed_id) else {
            return;
        };
        if !remove_chart_from_layout(&mut tab.charts, chart_id) {
            return;
        }
        tab.active_chart_page = tab
            .active_chart_page
            .min(chart_page_count(tab.charts.len()) - 1);
        let feed = feed_label(&tab.key);
        self.update_chart_requests(feed_id);
        self.logger.info(
            Some(feed),
            "Chart closed in this tab; calculation updated",
        );
    }

    fn show_log_window(&mut self, ctx: &egui::Context) {
        if !self.logs_open {
            self.logger.set_dialog_open(false);
            return;
        }

        let logger = self.logger.clone();
        let entries = logger.snapshot();
        let mut clear = false;
        egui::Window::new("Status and logs")
            .id(egui::Id::unique("ui-app-logs"))
            .open(&mut self.logs_open)
            .default_size([820.0, 420.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} entries · limit {}", entries.len(), 500));
                    if ui.button("Clear").clicked() {
                        clear = true;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for entry in &entries {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format_elapsed(entry.elapsed_ms))
                                        .monospace()
                                        .size(theme::TEXT_MICRO),
                                );
                                let (label, color) = match entry.level {
                                    LogLevel::Info => ("INFO", Color32::LIGHT_BLUE),
                                    LogLevel::Warning => ("WARN", Color32::YELLOW),
                                    LogLevel::Error => ("ERROR", Color32::LIGHT_RED),
                                };
                                ui.colored_label(color, label);
                                if let Some(feed) = &entry.feed {
                                    ui.monospace(feed);
                                }
                                ui.label(&entry.message);
                                if entry.repeat_count > 1 {
                                    ui.label(
                                        RichText::new(format!("×{}", entry.repeat_count))
                                            .color(MUTED)
                                            .small(),
                                    );
                                }
                            });
                        }
                    });
            });

        if clear {
            logger.clear();
        }
        logger.set_dialog_open(self.logs_open);
    }

    fn open_stop_loss_dialog(&mut self, feed_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.feed_id == feed_id) else {
            return;
        };

        self.stop_loss_open = true;
        self.stop_loss_copied_price = None;
        self.logger
            .info(Some(feed_label(&tab.key)), "Stop Loss dialog opened");
    }

    fn show_initial_market_dialog(&mut self, ctx: &egui::Context) {
        if !self.initial_setup_open {
            return;
        }

        let symbol_catalog = self.symbol_catalog.clone();
        let mut selected_market = None;
        egui::Modal::new(egui::Id::unique("ui-initial-market-dialog")).show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.heading(RichText::new("Select the market").color(TEXT));
            ui.label(
                RichText::new(
                    "Choose a source and symbol, then load one chart or the Intraday preset.",
                )
                .color(MUTED),
            );
            ui.add_space(8.0);

            let previous_source = self.initial_source.clone();
            egui::ComboBox::from_label("Source")
                .selected_text(source_label(&self.initial_source))
                .show_ui(ui, |ui| {
                    for (label, source) in source_options(&symbol_catalog) {
                        ui.selectable_value(&mut self.initial_source, source, label);
                    }
                });
            let source_changed = self.initial_source != previous_source;
            let symbols = choices_for_source(&self.initial_source, &symbol_catalog);
            if source_changed {
                if let Some(symbol) = symbols.first() {
                    self.initial_symbol = symbol.clone();
                } else {
                    self.initial_symbol.clear();
                }
                self.initial_symbol_filter.clear();
            }

            let source_catalog_status = symbol_catalog.status_for_source(&self.initial_source);
            let selected_symbol_text = symbols
                .iter()
                .find(|symbol| *symbol == &self.initial_symbol)
                .map(|symbol| choice_label(&self.initial_source, &symbol_catalog, symbol))
                .unwrap_or_else(|| {
                    if self.initial_symbol.is_empty() {
                        catalog_status_message(&self.initial_source, source_catalog_status)
                            .to_owned()
                    } else {
                        self.initial_symbol.clone()
                    }
                });
            egui::ComboBox::from_label("Symbol")
                .selected_text(&selected_symbol_text)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.initial_symbol_filter)
                            .desired_width(220.0)
                            .hint_text("Filter symbol"),
                    );
                    let query = self.initial_symbol_filter.trim().to_owned();
                    let matching_indices = if query.is_empty() {
                        self.initial_symbol_filter_cache.clear();
                        None
                    } else {
                        let symbol_list = symbol_catalog
                            .for_source(&self.initial_source)
                            .map(|source_catalog| source_catalog.symbols.clone())
                            .unwrap_or_else(|| Arc::from([]));
                        Some(self.initial_symbol_filter_cache.matching_indices(
                            &self.initial_source,
                            symbol_list,
                            &query,
                        ))
                    };
                    let row_count = matching_indices
                        .as_ref()
                        .map_or(symbols.len(), |indices| indices.len());
                    let row_height = ui.spacing().interact_size.y;
                    egui::ScrollArea::vertical().max_height(280.0).show_rows(
                        ui,
                        row_height,
                        row_count,
                        |ui, row_range| {
                            for row in row_range {
                                let index = matching_indices
                                    .as_ref()
                                    .map_or(row, |indices| indices[row]);
                                let symbol = &symbols[index];
                                let is_selected = symbol == &self.initial_symbol;
                                let label =
                                    choice_label(&self.initial_source, &symbol_catalog, symbol);
                                if ui.selectable_label(is_selected, label).clicked() {
                                    self.initial_symbol = symbol.clone();
                                    ui.close();
                                }
                            }
                        },
                    );
                });

            ui.label(
                RichText::new(catalog_status_message(
                    &self.initial_source,
                    source_catalog_status,
                ))
                .small()
                .color(MUTED),
            );

            egui::ComboBox::from_label("Timeframe")
                .selected_text(timeframe_label(&self.initial_timeframe))
                .show_ui(ui, |ui| {
                    for timeframe in TIMEFRAME_OPTIONS {
                        ui.selectable_value(
                            &mut self.initial_timeframe,
                            timeframe.to_string(),
                            timeframe_label(timeframe),
                        );
                    }
                });

            ui.add_space(12.0);
            let can_load = !self.initial_symbol.is_empty()
                && matches!(
                    source_catalog_status,
                    CatalogStatus::Ready | CatalogStatus::Stale
                )
                && symbols.iter().any(|symbol| symbol == &self.initial_symbol);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(can_load, egui::Button::new("Load chart"))
                    .clicked()
                {
                    selected_market = Some((
                        self.initial_source.clone(),
                        self.initial_symbol.clone(),
                        InitialLoadChoice::SingleChart,
                    ));
                }
                if ui
                    .add_enabled(can_load, egui::Button::new("Intraday preset"))
                    .on_hover_text("Open tabs for 1D, 4h, 30m, 5m, and 1m")
                    .clicked()
                {
                    selected_market = Some((
                        self.initial_source.clone(),
                        self.initial_symbol.clone(),
                        InitialLoadChoice::IntradayPreset,
                    ));
                }
            });
        });

        if let Some((source, symbol, choice)) = selected_market {
            self.initial_setup_open = false;
            match choice {
                InitialLoadChoice::SingleChart => {
                    let key = self.make_feed_key(
                        source.clone(),
                        symbol.clone(),
                        self.initial_timeframe.clone(),
                    );
                    self.logger
                        .info(Some(feed_label(&key)), "Initial market selection confirmed");
                    self.open_tab(source, symbol, self.initial_timeframe.clone());
                }
                InitialLoadChoice::IntradayPreset => {
                    self.open_intraday_preset(source, symbol);
                }
            }
        }
    }

    fn show_stop_loss_dialog(&mut self, ctx: &egui::Context) {
        if !self.stop_loss_open {
            return;
        }

        let active_feed = self.tabs.get(self.active_tab).map(|tab| {
            let snapshot = tab.snapshot_rx.borrow().clone();
            let live_price = snapshot
                .bars
                .last()
                .filter(|bar| !bar.is_final)
                .map(|bar| bar.candle.close)
                .filter(|price| price.is_finite() && *price > 0.0);
            (
                feed_label(&tab.key),
                tab.key.symbol.clone(),
                tab.key.timeframe.clone(),
                live_price,
            )
        });
        let mut copied_price = None;
        let mut close_dialog = false;
        let stop_loss_percent = &mut self.stop_loss_percent;
        let previous_copied_price = self.stop_loss_copied_price.clone();

        let response =
            egui::Modal::new(egui::Id::unique("ui-stop-loss-dialog")).show(ctx, |ui| {
                ui.set_min_width(340.0);
                ui.heading(RichText::new("Stop Loss calculator").color(TEXT));
                ui.add_space(8.0);

                if let Some((_, symbol, timeframe, Some(current_price))) = &active_feed {
                    ui.label(
                        RichText::new(format!("{symbol} · {timeframe} · Live Bar")).color(MUTED),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Current price").color(MUTED));
                        ui.label(
                            RichText::new(format_market_price(*current_price))
                                .size(theme::TEXT_3XL)
                                .monospace()
                                .strong()
                                .color(TEXT),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Stop Loss distance").color(MUTED));
                        ui.add(
                            egui::DragValue::new(stop_loss_percent)
                                .range(0..=100)
                                .suffix(" %"),
                        );
                    });

                    if let Some((long_stop_price, short_stop_price)) =
                        calculate_stop_loss_prices(*current_price, *stop_loss_percent)
                    {
                        ui.separator();
                        for (direction, stop_price) in
                            [("long", long_stop_price), ("short", short_stop_price)]
                        {
                            let formatted_price = format_market_price(stop_price);
                            ui.label(
                                RichText::new(format!("Stop Loss price ({direction})"))
                                    .color(MUTED),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&formatted_price)
                                        .size(theme::TEXT_3XL)
                                        .monospace()
                                        .strong()
                                        .color(Color32::RED),
                                );
                                if ui.button(format!("Copy {direction}")).clicked() {
                                    copied_price = Some(formatted_price.clone());
                                }
                            });
                            let description = if direction == "long" {
                                "Calculated below the current price."
                            } else {
                                "Calculated above the current price."
                            };
                            ui.label(RichText::new(description).small().color(MUTED));
                            if previous_copied_price.as_deref() == Some(formatted_price.as_str()) {
                                ui.label(
                                    RichText::new("Price copied to clipboard")
                                        .small()
                                        .color(LIME),
                                );
                            }
                            ui.add_space(6.0);
                        }
                    }
                } else {
                    ui.label(
                        RichText::new(
                            "No live Bar is available to calculate the current price.",
                        )
                        .color(MUTED),
                    );
                }

                ui.add_space(12.0);
                if ui.button("Close").clicked() {
                    close_dialog = true;
                }
            });

        if let Some(price) = copied_price {
            ctx.copy_text(price.clone());
            self.stop_loss_copied_price = Some(price.clone());
            if let Some((feed, _, _, _)) = active_feed {
                self.logger.info(
                    Some(feed),
                    format!("Stop Loss price {price} copied to clipboard"),
                );
            }
        }

        if close_dialog || response.should_close() {
            self.stop_loss_open = false;
        }
    }

    fn show_tab_content(
        ui: &mut egui::Ui,
        tab: &ChartTab,
        info_bar_visible: bool,
        action: &mut Option<TabAction>,
    ) -> egui::Rect {
        let snapshot = tab.snapshot_rx.borrow().clone();
        let last = snapshot.bars.last();
        let status_text = match &snapshot.status {
            FeedStatus::Loading => "Loading".to_string(),
            FeedStatus::Connecting => "Connecting".to_string(),
            FeedStatus::Live => "Live".to_string(),
            FeedStatus::Disconnected => "Reconnecting".to_string(),
            FeedStatus::Error(error) => format!("Error: {error}"),
        };

        if info_bar_visible {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&tab.key.source)
                        .size(theme::TEXT_BASE)
                        .color(MUTED),
                );
                ui.heading(
                    RichText::new(&tab.key.symbol)
                        .size(theme::TEXT_XL)
                        .strong()
                        .color(TEXT),
                );
                ui.label(
                    RichText::new(&tab.key.timeframe)
                        .size(theme::TEXT_BASE)
                        .strong()
                        .color(LIME)
                        .background_color(Color32::from_rgb(22, 48, 34)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let status_color = if matches!(&snapshot.status, FeedStatus::Live) {
                        LIME
                    } else {
                        MUTED
                    };
                    ui.label(
                        RichText::new(format!("● {status_text}"))
                            .size(theme::TEXT_BASE)
                            .color(status_color),
                    );
                    ui.label(
                        RichText::new(format!("{} OHLCV candles", snapshot.bars.len()))
                            .size(theme::TEXT_BASE)
                            .color(MUTED),
                    );
                });
            });

            ui.add_space(4.0);
            if let Some(last) = last {
                let change_color = if last.candle.is_bullish() { LIME } else { TEXT };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("O").size(theme::TEXT_BASE).color(MUTED));
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.open))
                            .size(theme::TEXT_BASE)
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("H").size(theme::TEXT_BASE).color(MUTED));
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.high))
                            .size(theme::TEXT_BASE)
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("L").size(theme::TEXT_BASE).color(MUTED));
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.low))
                            .size(theme::TEXT_BASE)
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("C").size(theme::TEXT_BASE).color(MUTED));
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.close))
                            .size(theme::TEXT_BASE)
                            .color(change_color)
                            .monospace()
                            .strong(),
                    );
                    ui.label(RichText::new("VOL").size(theme::TEXT_BASE).color(MUTED));
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.volume))
                            .size(theme::TEXT_BASE)
                            .color(TEXT)
                            .monospace(),
                    );
                });
            }
        }

        if let Some(error) = &snapshot.history_error {
            ui.colored_label(Color32::LIGHT_RED, format!("History: {error}"));
        }

        ui.horizontal(|ui| {
            let can_add_chart = tab.charts.len() < MAX_CHARTS;
            ui.menu_button("Add Chart", |ui| {
                for kind in ChartKind::ALL {
                    if ui
                        .add_enabled(can_add_chart, egui::Button::new(kind.menu_label()))
                        .clicked()
                    {
                        *action = Some(TabAction::AddChart {
                            feed_id: tab.feed_id,
                            kind,
                        });
                    }
                }
                if !can_add_chart {
                    ui.separator();
                    ui.label(
                        RichText::new("Limit of 8 Charts per tab")
                            .small()
                            .color(MUTED),
                    );
                }
            });
            if ui
                .add_enabled(
                    tab.requested_history < crate::market::MAX_HISTORY_LIMIT,
                    egui::Button::new("Load 50 more candles"),
                )
                .on_hover_text("The feed supports up to 1,500 candles per request")
                .clicked()
            {
                *action = Some(TabAction::LoadMoreHistory);
            }
            if ui.button("Stop Loss").clicked() {
                *action = Some(TabAction::OpenStopLoss {
                    feed_id: tab.feed_id,
                });
            }
            let page_count = chart_page_count(tab.charts.len());
            if ui
                .add_enabled(
                    tab.active_chart_page > 0,
                    egui::Button::new(RichText::new("‹").size(theme::TEXT_BASE)),
                )
                .on_hover_text("Previous page")
                .clicked()
            {
                *action = Some(TabAction::SetChartPage {
                    feed_id: tab.feed_id,
                    page: tab.active_chart_page - 1,
                });
            }
            ui.label(
                RichText::new(format!(
                    "Page {} / {page_count}",
                    tab.active_chart_page + 1
                ))
                .small()
                .color(MUTED),
            );
            if ui
                .add_enabled(
                    tab.active_chart_page + 1 < page_count,
                    egui::Button::new(RichText::new("›").size(theme::TEXT_BASE)),
                )
                .on_hover_text("Next page")
                .clicked()
            {
                *action = Some(TabAction::SetChartPage {
                    feed_id: tab.feed_id,
                    page: tab.active_chart_page + 1,
                });
            }
            let countdown_timestamp_ms = tab
                .countdown_zero_timestamp_ms
                .or_else(|| snapshot.bars.last().map(|bar| bar.timestamp_ms));
            let countdown = countdown_timestamp_ms.and_then(|timestamp_ms| {
                bar_close_countdown_seconds(timestamp_ms, &tab.key.timeframe, unix_time_ms())
            });
            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let countdown_text = countdown
                        .map(format_countdown)
                        .unwrap_or_else(|| "--:--".to_string());
                    let countdown_color = if countdown.is_some_and(|seconds| seconds > 0) {
                        LIME
                    } else {
                        MUTED
                    };
                    let response = ui.label(
                        RichText::new(countdown_text)
                            .size(theme::TEXT_BASE)
                            .color(countdown_color)
                            .monospace()
                            .strong(),
                    );
                    if let Some(seconds) = countdown {
                        response.on_hover_text(
                            "Time remaining based on the last Bar timestamp and this tab's timeframe.",
                        );
                        if seconds > 0 {
                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                        }
                    } else {
                        response.on_hover_text("Waiting for the last Bar.");
                    }
                    ui.label(
                        RichText::new("Bar close")
                            .size(theme::TEXT_BASE)
                            .color(MUTED),
                    );
                    egui::Frame::new()
                        .stroke(egui::Stroke::new(1.0, TEXT))
                        .inner_margin(egui::Margin::symmetric(5, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(timeframe_label(&tab.key.timeframe))
                                    .size(theme::TEXT_BASE)
                                    .color(LIME)
                                    .strong(),
                            );
                        });
                },
            );
        });

        ui.separator();
        ui.add_space(4.0);
        let available = ui.available_rect_before_wrap();
        let chart_area = available;
        ui.allocate_rect(chart_area, egui::Sense::hover());

        chart_area
    }
}

impl eframe::App for ChartApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.sync_symbol_catalog();
        self.tab_keyboard_action(ui.ctx());
        let mut action = self.chart_page_keyboard_action(ui.ctx());
        let mut chart_area = None;
        let layout_revision_before_panel = self.chart_layout_revision;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(14.0))
            .show(ui, |ui| {
                self.show_tabs(ui);
                self.update_bar_close_sounds(ui.ctx());
                ui.separator();
                ui.add_space(8.0);

                if let Some(tab) = self.tabs.get(self.active_tab) {
                    chart_area = Some(Self::show_tab_content(
                        ui,
                        tab,
                        self.info_bar_visible,
                        &mut action,
                    ));
                } else {
                    ui.add_space(48.0);
                    ui.vertical_centered(|ui| {
                        ui.heading(RichText::new("No charts open").color(TEXT));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Use «+» to choose source, symbol, and timeframe.")
                                .color(MUTED),
                        );
                    });
                }
            });

        if let Some(chart_area) = chart_area {
            let size = chart_area.size();
            let size_changed = self
                .chart_area_size
                .is_some_and(|previous_size| chart_area_size_changed(previous_size, size));
            let layout_changed = self.chart_layout_revision != layout_revision_before_panel;
            if layout_changed {
                self.chart_area_resize_last_change = None;
            } else if size_changed {
                self.chart_area_resize_last_change = Some(ui.input(|input| input.time));
            }
            self.chart_area_size = Some(size);

            if let Some(last_change) = self.chart_area_resize_last_change {
                let now = ui.input(|input| input.time);
                if let Some(delay) = chart_area_resize_delay(last_change, now) {
                    ui.ctx().request_repaint_after(delay);
                } else {
                    self.chart_layout_revision = self.chart_layout_revision.wrapping_add(1);
                    self.chart_area_resize_last_change = None;
                }
            }
        }

        if let (Some(tab), Some(chart_area)) = (self.tabs.get(self.active_tab), chart_area) {
            let chart_count = tab.charts.len();
            let page_range = chart_page_range(chart_count, tab.active_chart_page);
            let page_chart_count = page_range.len();
            let main_squeeze_page = tab.active_chart_page == 0
                && page_range.start == 0
                && page_chart_count == CHARTS_ON_FIRST_PAGE
                && tab.charts[0].kind == ChartKind::Main
                && tab.charts[1].kind == ChartKind::Squeeze;
            let snapshot = tab.snapshot_rx.borrow().clone();
            let indicators = tab.indicator_rx.borrow().clone();
            let feed = feed_label(&tab.key);
            for (index, chart) in tab
                .charts
                .iter()
                .copied()
                .skip(page_range.start)
                .take(page_chart_count)
                .enumerate()
            {
                let (default_pos, default_size, min_size) = chart_page_window_geometry(
                    chart_area,
                    index,
                    page_chart_count,
                    main_squeeze_page,
                );
                let closed = charts::show_window(
                    ui.ctx(),
                    chart,
                    tab.feed_id,
                    &feed,
                    &tab.key.timeframe,
                    tab.price_tick_size.as_deref(),
                    &snapshot,
                    &indicators,
                    &self.logger,
                    self.chart_layout_revision,
                    chart_area,
                    default_pos,
                    default_size,
                    min_size,
                    can_close_chart(&tab.charts, chart),
                );
                if closed {
                    action = Some(TabAction::RemoveChart {
                        feed_id: tab.feed_id,
                        chart_id: chart.id,
                    });
                }
            }
        }

        self.show_log_window(ui.ctx());

        match action {
            Some(TabAction::AddChart { feed_id, kind }) => self.add_chart(feed_id, kind),
            Some(TabAction::RemoveChart { feed_id, chart_id }) => {
                self.remove_chart(feed_id, chart_id)
            }
            Some(TabAction::SetChartPage { feed_id, page }) => self.set_chart_page(feed_id, page),
            Some(TabAction::LoadMoreHistory) => self.load_more_history(),
            Some(TabAction::OpenStopLoss { feed_id }) => self.open_stop_loss_dialog(feed_id),
            None => {}
        }
        self.show_stop_loss_dialog(ui.ctx());
        self.show_initial_market_dialog(ui.ctx());
    }
}

fn feed_label(key: &FeedKey) -> String {
    format!("{}/{}/{}", key.source, key.symbol, key.timeframe)
}

fn adjacent_tab_index(active_tab: usize, tab_count: usize, key: egui::Key) -> Option<usize> {
    if tab_count < 2 || active_tab >= tab_count {
        return None;
    }

    match key {
        egui::Key::ArrowUp => (active_tab + 1 < tab_count).then_some(active_tab + 1),
        egui::Key::ArrowDown => active_tab.checked_sub(1),
        _ => None,
    }
}

fn timeframe_millis(timeframe: &str) -> Option<u64> {
    match timeframe {
        "1m" => Some(60_000),
        "3m" => Some(180_000),
        "5m" => Some(300_000),
        "15m" => Some(900_000),
        "30m" => Some(1_800_000),
        "1h" => Some(3_600_000),
        "2h" => Some(7_200_000),
        "4h" => Some(14_400_000),
        "6h" => Some(21_600_000),
        "8h" => Some(28_800_000),
        "12h" => Some(43_200_000),
        "1d" => Some(86_400_000),
        "3d" => Some(259_200_000),
        "1w" => Some(604_800_000),
        _ => None,
    }
}

fn bar_close_countdown_seconds(bar_timestamp_ms: u64, timeframe: &str, now_ms: u64) -> Option<u64> {
    let close_timestamp_ms = bar_close_timestamp_ms(bar_timestamp_ms, timeframe)?;
    Some(close_timestamp_ms.saturating_sub(now_ms).div_ceil(1_000))
}

fn bar_close_timestamp_ms(bar_timestamp_ms: u64, timeframe: &str) -> Option<u64> {
    Some(bar_timestamp_ms.saturating_add(timeframe_millis(timeframe)?))
}

fn unix_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn format_countdown(seconds: u64) -> String {
    let hours = seconds / 3_600;
    let minutes = (seconds % 3_600) / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    } else {
        format!("{:02}:{seconds:02}", minutes)
    }
}

fn calculate_stop_loss_prices(current_price: f64, percentage: u32) -> Option<(f64, f64)> {
    if !current_price.is_finite() || current_price <= 0.0 || percentage > 100 {
        return None;
    }

    let distance = f64::from(percentage) / 100.0;
    let long_stop_price = current_price * (1.0 - distance);
    let short_stop_price = current_price * (1.0 + distance);
    short_stop_price
        .is_finite()
        .then_some((long_stop_price, short_stop_price))
}

fn format_market_price(price: f64) -> String {
    format_numeric_price(price)
}

fn add_chart_to_layout(chart_layout: &mut ChartLayout, chart: Chart) -> bool {
    if chart_layout.len() >= MAX_CHARTS {
        return false;
    }
    chart_layout.push(chart);
    true
}

fn chart_page_count(chart_count: usize) -> usize {
    if chart_count <= CHARTS_ON_FIRST_PAGE {
        1
    } else {
        1usize
            .saturating_add(
                chart_count
                    .saturating_sub(CHARTS_ON_FIRST_PAGE)
                    .div_ceil(CHARTS_PER_PAGE),
            )
            .clamp(1, MAX_CHART_PAGES)
    }
}

fn chart_page_range(chart_count: usize, page: usize) -> std::ops::Range<usize> {
    let page = page.min(MAX_CHART_PAGES - 1);
    let (start, end) = if page == 0 {
        (0, CHARTS_ON_FIRST_PAGE)
    } else {
        let start = CHARTS_ON_FIRST_PAGE + (page - 1) * CHARTS_PER_PAGE;
        (start, start + CHARTS_PER_PAGE)
    };
    start.min(chart_count)..end.min(chart_count)
}

fn chart_page_for_chart_index(index: usize) -> usize {
    if index < CHARTS_ON_FIRST_PAGE {
        0
    } else {
        1 + (index - CHARTS_ON_FIRST_PAGE) / CHARTS_PER_PAGE
    }
}

fn can_close_chart(chart_layout: &ChartLayout, chart: Chart) -> bool {
    chart_layout.len() > 1
        && !chart_layout
            .first()
            .is_some_and(|primary| primary.id == chart.id && primary.kind == ChartKind::Main)
}

fn remove_chart_from_layout(chart_layout: &mut ChartLayout, chart_id: u64) -> bool {
    let Some(chart_index) = chart_layout.iter().position(|chart| chart.id == chart_id) else {
        return false;
    };
    if !can_close_chart(chart_layout, chart_layout[chart_index]) {
        return false;
    }
    chart_layout.remove(chart_index);
    true
}

fn chart_window_geometry(
    chart_area: egui::Rect,
    index: usize,
    chart_count: usize,
) -> (egui::Pos2, egui::Vec2, egui::Vec2) {
    let columns = (chart_count.max(1) as f32).sqrt().ceil() as usize;
    let rows = chart_count.max(1).div_ceil(columns);
    let width = (chart_area.width() / columns as f32).max(1.0);
    let height = (chart_area.height() / rows as f32).max(1.0);
    let column = index % columns;
    let row = index / columns;
    let size = egui::vec2(width, height).min(chart_area.size());
    let position = egui::pos2(
        chart_area.left() + column as f32 * width,
        chart_area.top() + row as f32 * height,
    );
    let min_size = egui::vec2((size.x * 0.55).min(260.0), (size.y * 0.55).min(180.0))
        .max(egui::vec2(1.0, 1.0));
    (position, size, min_size)
}

fn chart_page_window_geometry(
    chart_area: egui::Rect,
    index: usize,
    chart_count: usize,
    main_squeeze_page: bool,
) -> (egui::Pos2, egui::Vec2, egui::Vec2) {
    if main_squeeze_page && chart_count == CHARTS_ON_FIRST_PAGE {
        let main_height = chart_area.height() * MAIN_TO_SQUEEZE_HEIGHT_RATIO
            / (MAIN_TO_SQUEEZE_HEIGHT_RATIO + 1.0);
        let height = if index == 0 {
            main_height
        } else {
            chart_area.height() - main_height
        }
        .max(1.0);
        let size = egui::vec2(chart_area.width(), height).min(chart_area.size());
        let top = if index == 0 {
            chart_area.top()
        } else {
            chart_area.top() + main_height
        };
        let position = egui::pos2(chart_area.left(), top);
        let min_size = egui::vec2((size.x * 0.55).min(260.0), (size.y * 0.55).min(180.0))
            .max(egui::vec2(1.0, 1.0));
        (position, size, min_size)
    } else {
        chart_window_geometry(chart_area, index, chart_count)
    }
}

fn chart_area_size_changed(previous: egui::Vec2, current: egui::Vec2) -> bool {
    (previous.x - current.x).abs() >= CHART_AREA_RESIZE_THRESHOLD
        || (previous.y - current.y).abs() >= CHART_AREA_RESIZE_THRESHOLD
}

fn chart_area_resize_delay(last_change: f64, now: f64) -> Option<Duration> {
    let remaining = CHART_AREA_RESIZE_DEBOUNCE.as_secs_f64() - (now - last_change);
    (remaining > 0.000_001).then(|| Duration::from_secs_f64(remaining))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::charts::{Chart, ChartKind};

    use super::{
        ChartLayout, INTRADAY_PRESET_TIMEFRAMES, MAX_CHART_PAGES, MAX_CHARTS, SymbolFilterCache,
        add_chart_to_layout, adjacent_tab_index, bar_close_countdown_seconds,
        bar_close_timestamp_ms, calculate_stop_loss_prices, can_close_chart,
        catalog_status_message, chart_area_resize_delay, chart_area_size_changed, chart_page_count,
        chart_page_for_chart_index, chart_page_range, chart_page_window_geometry,
        chart_window_geometry, choices_for_source, contains_ascii_case_insensitive,
        feed_key_from_catalog, format_countdown, format_market_price, price_tick_size_from_catalog,
        remove_chart_from_layout, source_label, source_options, timeframe_label,
    };
    use crate::symbol_catalog::{
        CatalogLoadStatus, CatalogStatus, SourceCatalog, SymbolCatalog, SymbolMetadata,
    };
    use eframe::egui::{self, Rect, pos2};

    fn layout(ids: &[u64]) -> ChartLayout {
        ids.iter()
            .map(|id| Chart::new(*id, ChartKind::Main))
            .collect()
    }

    fn ids(chart_layout: &ChartLayout) -> Vec<u64> {
        chart_layout.iter().map(|chart| chart.id).collect()
    }

    #[test]
    fn intraday_preset_has_expected_timeframes_and_daily_label() {
        assert_eq!(INTRADAY_PRESET_TIMEFRAMES, ["1d", "4h", "30m", "5m", "1m"]);
        assert_eq!(timeframe_label("1d"), "1D");
        assert_eq!(timeframe_label("4h"), "4h");
    }

    #[test]
    fn arrow_keys_select_adjacent_tabs_without_wrapping_at_the_ends() {
        assert_eq!(adjacent_tab_index(1, 3, egui::Key::ArrowUp), Some(2));
        assert_eq!(adjacent_tab_index(2, 3, egui::Key::ArrowUp), None);
        assert_eq!(adjacent_tab_index(1, 3, egui::Key::ArrowDown), Some(0));
        assert_eq!(adjacent_tab_index(0, 3, egui::Key::ArrowDown), None);
        assert_eq!(adjacent_tab_index(0, 1, egui::Key::ArrowDown), None);
        assert_eq!(adjacent_tab_index(3, 3, egui::Key::ArrowUp), None);
        assert_eq!(adjacent_tab_index(1, 3, egui::Key::ArrowLeft), None);
    }

    fn catalog_with(binance_futures: SourceCatalog) -> SymbolCatalog {
        SymbolCatalog {
            load_status: CatalogLoadStatus::Ready,
            sources: [
                ("binance-futures".to_owned(), binance_futures),
                (
                    "binance-spot".to_owned(),
                    SourceCatalog {
                        status: CatalogStatus::Loading,
                        symbols: Vec::<String>::new().into(),
                        records: Vec::new().into(),
                    },
                ),
            ]
            .into(),
        }
    }

    #[test]
    fn symbol_choices_match_the_binance_ohlcv_feed() {
        let catalog = catalog_with(SourceCatalog {
            status: CatalogStatus::Ready,
            symbols: vec![
                "BTCUSDT".to_owned(),
                "ETHUSDT".to_owned(),
                "ADAUSDT".to_owned(),
                "SOLUSDT".to_owned(),
            ]
            .into(),
            records: vec![SymbolMetadata {
                rank: Some(1),
                symbol: "BTCUSDT".to_owned(),
                source_data: None,
                price_tick_size: Some("0.05000000".to_owned()),
                raw_payload: None,
            }]
            .into(),
        });
        assert_eq!(
            choices_for_source("binance-futures", &catalog)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["BTCUSDT", "ETHUSDT", "ADAUSDT", "SOLUSDT"]
        );
        assert_eq!(source_label("binance-futures"), "Binance Futures");
        assert_eq!(source_label("binance-spot"), "Binance Spot");
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "binance-futures".to_owned(),
                "BTCUSDT".to_owned(),
                "1m".to_owned(),
            )
            .source,
            "binance-futures"
        );
        assert_eq!(
            price_tick_size_from_catalog(&catalog, "binance-futures", "BTCUSDT").as_deref(),
            Some("0.05000000")
        );
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "binance-spot".to_owned(),
                "BTCUSDT".to_owned(),
                "1m".to_owned(),
            )
            .source,
            "binance-spot"
        );
        assert_eq!(
            source_options(&catalog),
            vec![
                ("Binance Futures".to_owned(), "binance-futures".to_owned()),
                ("Binance Spot".to_owned(), "binance-spot".to_owned()),
                ("Twelve Data".to_owned(), "twelvedata".to_owned()),
            ]
        );
    }

    #[test]
    fn spot_catalog_choices_use_the_spot_feed_source() {
        let mut catalog = catalog_with(SourceCatalog {
            status: CatalogStatus::Loading,
            symbols: Vec::<String>::new().into(),
            records: Vec::new().into(),
        });
        catalog.sources.insert(
            "binance-spot".to_owned(),
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec!["BTCUSDT".to_owned(), "BTCUSDC".to_owned()].into(),
                records: vec![SymbolMetadata {
                    rank: Some(1),
                    symbol: "BTCUSDT".to_owned(),
                    source_data: None,
                    price_tick_size: None,
                    raw_payload: None,
                }]
                .into(),
            },
        );

        assert_eq!(
            choices_for_source("binance-spot", &catalog)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["BTCUSDT", "BTCUSDC"]
        );
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "binance-spot".to_owned(),
                "BTCUSDT".to_owned(),
                "1m".to_owned(),
            )
            .source,
            "binance-spot"
        );
    }

    #[test]
    fn twelve_data_choices_use_the_complete_dynamic_catalog() {
        let mut catalog = catalog_with(SourceCatalog {
            status: CatalogStatus::Loading,
            symbols: Vec::<String>::new().into(),
            records: Vec::new().into(),
        });
        catalog.sources.insert(
            "twelvedata".to_owned(),
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec![
                    "AAPL".to_owned(),
                    "BTC/USD".to_owned(),
                    "EUR/USD".to_owned(),
                ]
                .into(),
                records: Vec::new().into(),
            },
        );

        assert_eq!(
            choices_for_source("twelvedata", &catalog)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["AAPL", "BTC/USD", "EUR/USD"]
        );
        assert!(choices_for_source("twelvedata", &SymbolCatalog::loading()).is_empty());
        assert_eq!(source_label("twelvedata"), "Twelve Data");
    }

    #[test]
    fn symbol_filter_cache_reuses_matches_until_query_changes() {
        let symbols: Arc<[String]> = vec![
            "AAPL".to_owned(),
            "BTC/USD".to_owned(),
            "EUR/USD".to_owned(),
        ]
        .into();
        let mut cache = SymbolFilterCache::default();

        let matches = cache.matching_indices("twelvedata", symbols.clone(), "usd");
        assert_eq!(matches.as_ref(), &[1, 2]);
        assert!(Arc::ptr_eq(
            &matches,
            &cache.matching_indices("twelvedata", symbols.clone(), "usd"),
        ));
        assert_eq!(
            cache
                .matching_indices("twelvedata", symbols, "aapl")
                .as_ref(),
            &[0]
        );
    }

    #[test]
    fn catalog_symbols_keep_the_service_value_and_forward_metadata() {
        let payload = serde_json::json!({
            "rank": 1,
            "symbol": "BTCUSDT",
            "source_data": {"feed": {"volume": "123"}},
            "price_tick_size": "0.01",
        });
        let catalog = catalog_with(SourceCatalog {
            status: CatalogStatus::Ready,
            symbols: vec!["BTCUSDT".to_owned()].into(),
            records: vec![SymbolMetadata {
                rank: Some(1),
                symbol: "BTCUSDT".to_owned(),
                source_data: Some(serde_json::json!({"feed": {"volume": "123"}})),
                price_tick_size: Some("0.01".to_owned()),
                raw_payload: Some(payload.clone()),
            }]
            .into(),
        });
        let symbol = choices_for_source("binance-futures", &catalog)[0].clone();

        assert_eq!(symbol, "BTCUSDT");
        assert!(contains_ascii_case_insensitive(&symbol, "btc"));
        let feed_key = feed_key_from_catalog(
            &catalog,
            "binance-futures".to_owned(),
            symbol,
            "1m".to_owned(),
        );
        assert_eq!(feed_key.symbol, "BTCUSDT");
        assert_eq!(feed_key.symbol_metadata, Some(payload.to_string()));
    }

    #[test]
    fn catalog_sources_have_no_static_symbol_fallback_when_empty() {
        assert!(choices_for_source("binance-futures", &SymbolCatalog::loading()).is_empty());
        assert!(choices_for_source("binance-spot", &SymbolCatalog::loading()).is_empty());

        let sources = source_options(&SymbolCatalog::loading());
        assert!(
            sources
                .iter()
                .any(|(_, source)| source == "binance-futures")
        );
        assert!(sources.iter().any(|(_, source)| source == "binance-spot"));
        assert!(sources.iter().any(|(_, source)| source == "twelvedata"));
    }

    #[test]
    fn initial_catalog_load_shows_a_loading_message() {
        let catalog = SymbolCatalog::loading();

        assert!(
            catalog_status_message(
                "binance-futures",
                catalog.status_for_source("binance-futures")
            )
            .contains("Querying")
        );
    }

    #[test]
    fn chart_windows_start_inside_the_tab_chart_area() {
        let area = Rect::from_min_max(pos2(20.0, 40.0), pos2(1220.0, 740.0));

        for index in 0..4 {
            let (position, size, _) = chart_window_geometry(area, index, 4);
            let window = Rect::from_min_size(position, size);
            assert!(area.contains_rect(window));
        }
    }

    #[test]
    fn two_chart_windows_fill_the_tab_chart_area() {
        let area = Rect::from_min_max(pos2(20.0, 40.0), pos2(1220.0, 740.0));
        let (left_pos, left_size, _) = chart_window_geometry(area, 0, 2);
        let (right_pos, right_size, _) = chart_window_geometry(area, 1, 2);
        let left = Rect::from_min_size(left_pos, left_size);
        let right = Rect::from_min_size(right_pos, right_size);

        assert_eq!(left.min, area.min);
        assert_eq!(right.min.x, left.max.x);
        assert_eq!(left.height(), area.height());
        assert_eq!(right.height(), area.height());
        assert_eq!(right.max, area.max);
    }

    #[test]
    fn main_and_squeeze_are_stacked_vertically_on_the_first_page() {
        let area = Rect::from_min_max(pos2(20.0, 40.0), pos2(1220.0, 740.0));
        let (main_pos, main_size, _) = chart_page_window_geometry(area, 0, 2, true);
        let (squeeze_pos, squeeze_size, _) = chart_page_window_geometry(area, 1, 2, true);
        let main = Rect::from_min_size(main_pos, main_size);
        let squeeze = Rect::from_min_size(squeeze_pos, squeeze_size);

        assert_eq!(main.min, area.min);
        assert_eq!(squeeze.min.x, main.min.x);
        assert_eq!(squeeze.min.y, main.max.y);
        assert_eq!(main.width(), area.width());
        assert_eq!(squeeze.width(), area.width());
        assert_eq!(squeeze.max, area.max);
        assert!((main.height() - squeeze.height() * 2.0).abs() < 0.001);
    }

    #[test]
    fn chart_area_resizes_only_for_meaningful_dimension_changes() {
        let initial_size = egui::vec2(1_000.0, 700.0);

        assert!(!chart_area_size_changed(
            initial_size,
            egui::vec2(1_000.05, 700.05)
        ));
        assert!(chart_area_size_changed(
            initial_size,
            egui::vec2(1_000.5, 700.0)
        ));
        assert!(chart_area_size_changed(
            initial_size,
            egui::vec2(1_000.0, 699.5)
        ));
    }

    #[test]
    fn chart_layout_waits_until_resizing_has_settled() {
        assert_eq!(
            chart_area_resize_delay(1.0, 1.1),
            Some(std::time::Duration::from_millis(50))
        );
        assert_eq!(chart_area_resize_delay(1.0, 1.15), None);
        assert_eq!(chart_area_resize_delay(1.0, 1.2), None);
    }

    #[test]
    fn adding_and_removing_charts_only_changes_the_requested_tab() {
        let mut first_tab_charts = layout(&[1, 2]);
        let second_tab_charts = layout(&[3, 4]);

        assert!(add_chart_to_layout(
            &mut first_tab_charts,
            Chart::new(5, ChartKind::Main)
        ));
        assert!(remove_chart_from_layout(&mut first_tab_charts, 2));

        assert_eq!(ids(&first_tab_charts), [1, 5]);
        assert_eq!(ids(&second_tab_charts), [3, 4]);
    }

    #[test]
    fn primary_main_chart_cannot_be_closed() {
        let mut charts = vec![
            Chart::new(1, ChartKind::Main),
            Chart::new(2, ChartKind::Adx),
        ];

        assert!(!can_close_chart(&charts, charts[0]));
        assert!(can_close_chart(&charts, charts[1]));
        assert!(!remove_chart_from_layout(&mut charts, 1));
        assert!(remove_chart_from_layout(&mut charts, 2));
        assert_eq!(ids(&charts), [1]);
    }

    #[test]
    fn a_tab_cannot_remove_its_last_chart() {
        let mut charts = layout(&[1]);

        assert!(!remove_chart_from_layout(&mut charts, 1));
        assert_eq!(ids(&charts), [1]);
    }

    #[test]
    fn main_and_squeeze_share_page_one_and_remaining_charts_follow() {
        assert_eq!(chart_page_count(0), 1);
        assert_eq!(chart_page_count(1), 1);
        assert_eq!(chart_page_count(2), 1);
        assert_eq!(chart_page_count(3), 2);
        assert_eq!(chart_page_count(6), 2);
        assert_eq!(chart_page_count(7), 3);
        assert_eq!(chart_page_count(8), 3);

        assert_eq!(chart_page_range(8, 0), 0..2);
        assert_eq!(chart_page_range(5, 1), 2..5);
        assert_eq!(chart_page_range(8, 1), 2..6);
        assert_eq!(chart_page_range(8, 2), 6..8);
        assert_eq!(chart_page_for_chart_index(0), 0);
        assert_eq!(chart_page_for_chart_index(1), 0);
        assert_eq!(chart_page_for_chart_index(2), 1);
        assert_eq!(chart_page_for_chart_index(5), 1);
        assert_eq!(chart_page_for_chart_index(6), 2);
    }

    #[test]
    fn a_single_chart_window_covers_the_entire_chart_area() {
        let area = Rect::from_min_max(pos2(20.0, 40.0), pos2(1220.0, 740.0));
        let (position, size, _) = chart_window_geometry(area, 0, 1);

        assert_eq!(position, area.min);
        assert_eq!(size, area.size());
    }

    #[test]
    fn a_tab_cannot_add_more_than_eight_charts() {
        let mut charts = layout(&[1, 2, 3, 4, 5, 6, 7]);

        assert!(add_chart_to_layout(
            &mut charts,
            Chart::new(8, ChartKind::Main)
        ));
        assert!(!add_chart_to_layout(
            &mut charts,
            Chart::new(9, ChartKind::Main)
        ));
        assert_eq!(charts.len(), MAX_CHARTS);
        assert_eq!(chart_page_count(charts.len()), MAX_CHART_PAGES);
    }

    #[test]
    fn bar_close_countdown_uses_the_tab_timeframe_and_last_bar_timestamp() {
        assert_eq!(bar_close_timestamp_ms(1_000_000, "5m"), Some(1_300_000));
        assert_eq!(bar_close_timestamp_ms(1_000_000, "unknown"), None);
        assert_eq!(
            bar_close_countdown_seconds(1_000_000, "5m", 1_004_000),
            Some(296)
        );
        assert_eq!(
            bar_close_countdown_seconds(1_000_000, "5m", 1_300_000),
            Some(0)
        );
        assert_eq!(
            bar_close_countdown_seconds(1_000_000, "unknown", 1_004_000),
            None
        );
    }

    #[test]
    fn countdown_formats_minutes_and_hours() {
        assert_eq!(format_countdown(65), "01:05");
        assert_eq!(format_countdown(3_661), "01:01:01");
    }

    #[test]
    fn stop_loss_prices_calculate_long_below_and_short_above_the_live_price() {
        assert_eq!(calculate_stop_loss_prices(100.0, 5), Some((95.0, 105.0)));
        assert_eq!(calculate_stop_loss_prices(100.0, 0), Some((100.0, 100.0)));
        assert_eq!(calculate_stop_loss_prices(100.0, 100), Some((0.0, 200.0)));
    }

    #[test]
    fn stop_loss_prices_reject_invalid_prices_and_percentages() {
        assert_eq!(calculate_stop_loss_prices(0.0, 5), None);
        assert_eq!(calculate_stop_loss_prices(f64::NAN, 5), None);
        assert_eq!(calculate_stop_loss_prices(100.0, 101), None);
        assert_eq!(calculate_stop_loss_prices(f64::MAX, 100), None);
    }

    #[test]
    fn market_price_format_trims_unused_decimal_zeros() {
        assert_eq!(format_market_price(123.45), "123.45");
        assert_eq!(format_market_price(123.0), "123");
        assert_eq!(format_market_price(0.00001234), "0.00001234");
        assert_eq!(format_market_price(0.000000000012345), "0.000000000012345");
    }
}
