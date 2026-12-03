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
    symbol_catalog::{CatalogLoadStatus, CatalogStatus, SymbolCatalog, SymbolChoice},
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

const CHARTS_PER_PAGE: usize = 4;
const CHARTS_ON_FIRST_PAGE: usize = 2;
const MAIN_TO_SQUEEZE_HEIGHT_RATIO: f32 = 2.0;
const MAX_CHART_PAGES: usize = 3;
const MAX_CHARTS: usize = 8;
const TWELVEDATA_SOURCE: (&str, &str) = ("Twelve Data", "twelvedata");
const TWELVEDATA_SYMBOLS: [&str; 1] = ["EUR/USD"];
const TIMEFRAME_OPTIONS: [&str; 14] = [
    "1m", "3m", "5m", "15m", "30m", "1h", "2h", "4h", "6h", "8h", "12h", "1d", "3d", "1w",
];

fn choices_for_source(source: &str, catalog: &SymbolCatalog) -> Vec<SymbolChoice> {
    match source {
        "twelvedata" => TWELVEDATA_SYMBOLS
            .iter()
            .map(|symbol| SymbolChoice {
                symbol: (*symbol).to_owned(),
                provider_id: None,
            })
            .collect(),
        _ => catalog
            .for_source(source)
            .map(|catalog| catalog.choices())
            .unwrap_or_default(),
    }
}

fn choice_label(source: &str, catalog: &SymbolCatalog, choice: &SymbolChoice) -> String {
    catalog
        .for_source(source)
        .map(|source_catalog| source_catalog.choice_label(choice))
        .unwrap_or_else(|| choice.symbol.clone())
}

fn choice_matches(choice: &SymbolChoice, symbol: &str, provider_id: Option<&str>) -> bool {
    choice.symbol == symbol && choice.provider_id.as_deref() == provider_id
}

fn contains_ascii_case_insensitive(value: &str, query: &str) -> bool {
    query.is_empty()
        || value
            .as_bytes()
            .windows(query.len())
            .any(|candidate| candidate.eq_ignore_ascii_case(query.as_bytes()))
}

fn catalog_status_message(source: &str, status: CatalogStatus) -> &'static str {
    match (source, status) {
        ("coingecko", CatalogStatus::Loading) => "Consultando catálogo CoinGecko…",
        ("coingecko", CatalogStatus::Ready) => "Catálogo CoinGecko disponible",
        ("coingecko", CatalogStatus::Empty) => {
            "Catálogo CoinGecko vacío; revisa el servicio symbols"
        }
        (_, CatalogStatus::Loading) => "Consultando catálogo Binance…",
        (_, CatalogStatus::Ready) => "Catálogo Binance disponible",
        (_, CatalogStatus::Stale) => "Sin conexión; usando el último catálogo cargado",
        (_, CatalogStatus::Empty) => "El catálogo de symbols está vacío",
        (_, CatalogStatus::Unavailable) => "Catálogo no disponible; revisa UI_SYMBOLS_URL y symbols",
    }
}

fn source_label(source: &str) -> String {
    match source {
        "binance-futures" => "Binance Futures".to_owned(),
        "binance-spot" => "Binance Spot".to_owned(),
        "coingecko" => "CoinGecko".to_owned(),
        "twelvedata" => TWELVEDATA_SOURCE.0.to_owned(),
        _ => source.to_owned(),
    }
}

fn source_options(catalog: &SymbolCatalog) -> Vec<(String, String)> {
    let sources = if catalog.load_status == CatalogLoadStatus::Loading {
        vec![
            "binance-futures".to_owned(),
            "binance-spot".to_owned(),
            "coingecko".to_owned(),
        ]
    } else {
        catalog.source_ids().map(str::to_owned).collect()
    };
    let mut options = sources
        .into_iter()
        .filter_map(|source| {
            let label = match source.as_str() {
                // These are the catalog sources with a matching live feed.
                "binance-futures" | "binance-spot" | "coingecko" => source_label(&source),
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

fn feed_key_from_catalog(
    catalog: &SymbolCatalog,
    source: String,
    symbol: String,
    provider_id: Option<String>,
    timeframe: String,
) -> FeedKey {
    let metadata = catalog.for_source(&source).and_then(|source_catalog| {
        source_catalog.record_for_choice(&symbol, provider_id.as_deref())
    });
    let provider_id = if source == "coingecko" {
        metadata
            .and_then(|record| record.provider_id.clone())
            .or(provider_id)
    } else {
        None
    };
    FeedKey {
        source,
        symbol,
        timeframe,
        provider_id,
        network: metadata.and_then(|record| record.network.clone()),
        pool_address: metadata.and_then(|record| record.pool_address.clone()),
        symbol_metadata: metadata
            .and_then(|record| record.raw_payload.as_ref())
            .map(serde_json::Value::to_string),
    }
}

fn price_tick_size_from_catalog(
    catalog: &SymbolCatalog,
    source: &str,
    symbol: &str,
    provider_id: Option<&str>,
) -> Option<String> {
    catalog
        .for_source(source)?
        .record_for_choice(symbol, provider_id)?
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
    strategy_open: bool,
    info_bar_visible: bool,
    chart_layout_revision: u64,
    stop_loss_open: bool,
    stop_loss_percent: u32,
    stop_loss_copied_price: Option<String>,
    initial_setup_open: bool,
    initial_source: String,
    initial_symbol: String,
    initial_provider_id: Option<String>,
    initial_symbol_filter: String,
    add_symbol_filter: String,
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

impl ChartApp {
    pub fn new(cc: &eframe::CreationContext<'_>, config: UiConfig) -> Self {
        theme::set_green_dark_theme(&cc.egui_ctx);
        let logger = AppLogger::new(cc.egui_ctx.clone());
        logger.info(None, "Aplicación iniciada");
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
            strategy_open: false,
            info_bar_visible: false,
            chart_layout_revision: 0,
            stop_loss_open: false,
            stop_loss_percent: 1,
            stop_loss_copied_price: None,
            initial_setup_open: true,
            initial_source: "binance-futures".to_string(),
            initial_symbol: config.symbol,
            initial_provider_id: None,
            initial_symbol_filter: String::new(),
            add_symbol_filter: String::new(),
            initial_timeframe: "1m".to_string(),
            symbol_catalog,
        }
    }

    fn sync_symbol_catalog(&mut self) {
        let catalog = self.network.symbol_catalog.borrow_and_update().clone();
        if catalog == self.symbol_catalog {
            return;
        }

        self.symbol_catalog = catalog;
        let options = source_options(&self.symbol_catalog);
        if !options
            .iter()
            .any(|(_, source)| source == &self.initial_source)
            && let Some((_, source)) = options.first()
        {
            let previous_source = std::mem::replace(&mut self.initial_source, source.clone());
            self.initial_symbol.clear();
            self.initial_provider_id = None;
            self.initial_symbol_filter.clear();
            self.logger.info(
                None,
                format!(
                    "Source inicial {previous_source} ya no está disponible en /symbols; seleccionado {source}"
                ),
            );
        }
        let choices = choices_for_source(&self.initial_source, &self.symbol_catalog);
        if choices.is_empty() {
            return;
        }

        if choices.iter().any(|choice| {
            choice_matches(
                choice,
                &self.initial_symbol,
                self.initial_provider_id.as_deref(),
            )
        }) {
            return;
        }

        if self.initial_provider_id.is_none()
            && let Some(choice) = choices
                .iter()
                .find(|choice| choice.symbol == self.initial_symbol)
        {
            self.initial_provider_id = choice.provider_id.clone();
            return;
        }

        if let Some(choice) = choices.first() {
            let previous = std::mem::replace(&mut self.initial_symbol, choice.symbol.clone());
            let previous_provider =
                std::mem::replace(&mut self.initial_provider_id, choice.provider_id.clone());
            self.logger.info(
                None,
                format!(
                    "Símbolo inicial {previous} ({}) no está en el catálogo {}; seleccionado {} ({})",
                    previous_provider.as_deref().unwrap_or("sin provider_id"),
                    self.initial_source,
                    choice.symbol,
                    choice.provider_id.as_deref().unwrap_or("sin provider_id")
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
                    ui.menu_button(RichText::new("+").strong().color(LIME), |ui| {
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
                                    let choices =
                                        choices_for_source(source.as_str(), &symbol_catalog);
                                    if choices.is_empty() {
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
                                    if source != "twelvedata" {
                                        ui.label(
                                            RichText::new(format!("{} símbolos", choices.len()))
                                                .small()
                                                .color(MUTED),
                                        );
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.add_symbol_filter)
                                            .desired_width(220.0)
                                            .hint_text("Filtrar símbolo"),
                                    );
                                    let query = self.add_symbol_filter.trim();
                                    let mut matching_symbols = 0;
                                    egui::ScrollArea::vertical()
                                        .max_height(340.0)
                                        .show(ui, |ui| {
                                            for choice in choices.into_iter().filter(|choice| {
                                                contains_ascii_case_insensitive(
                                                     &choice_label(
                                                         source.as_str(),
                                                         &symbol_catalog,
                                                         choice,
                                                     ),
                                                    query,
                                                )
                                            }) {
                                                let label =
                                                    choice_label(
                                                        source.as_str(),
                                                        &symbol_catalog,
                                                        &choice,
                                                    );
                                                matching_symbols += 1;
                                                ui.menu_button(label, |ui| {
                                                    for timeframe in TIMEFRAME_OPTIONS {
                                                        if ui.button(timeframe).clicked() {
                                                            add_tab = Some((
                                                                source.clone(),
                                                                choice.symbol.clone(),
                                                                choice.provider_id.clone(),
                                                                timeframe.to_string(),
                                                            ));
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                            }
                                        });
                                    if matching_symbols == 0 {
                                        ui.label(
                                            RichText::new("Sin coincidencias").small().color(MUTED),
                                        );
                                    }
                                });
                        }
                    })
                    .response
                    .on_hover_text("Añadir source, símbolo y temporalidad");
                    if ui
                        .selectable_label(self.info_bar_visible, "Info")
                        .on_hover_text("Mostrar u ocultar la barra de información")
                        .clicked()
                    {
                        toggle_info_bar = true;
                    }
                    if ui.button("Logs").on_hover_text("Estado y logs").clicked() {
                        self.logs_open = true;
                        self.logger.set_dialog_open(true);
                    }
                    if ui
                        .button("strategy")
                        .on_hover_text("Mostrar estrategia")
                        .clicked()
                    {
                        self.strategy_open = true;
                        let feed = self
                            .tabs
                            .get(self.active_tab)
                            .map(|tab| feed_label(&tab.key));
                        self.logger.info(feed, "Diálogo Strategy abierto");
                    }

                    egui::ScrollArea::horizontal()
                        .id_salt("chart-tabs-scroll")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (index, tab) in self.tabs.iter().enumerate() {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    let tab_choice = SymbolChoice {
                                        symbol: tab.key.symbol.clone(),
                                        provider_id: tab.key.provider_id.clone(),
                                    };
                                    let display_symbol =
                                        choice_label(&tab.key.source, &symbol_catalog, &tab_choice);
                                    if ui
                                        .selectable_label(
                                            self.active_tab == index,
                                            RichText::new(format!(
                                                "{} · {}  {}",
                                                tab.key.source, display_symbol, tab.key.timeframe
                                            ))
                                            .small()
                                            .strong(),
                                        )
                                        .clicked()
                                    {
                                        activate_tab = Some(index);
                                    }

                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Cerrar pestaña")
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
                "Barra de información activada"
            } else {
                "Barra de información ocultada para ampliar el espacio de los charts"
            };
            self.logger.info(feed, message);
        }

        if let Some(index) = close_tab {
            self.close_tab(index);
        } else if let Some((source, symbol, provider_id, timeframe)) = add_tab {
            if let Some(index) = self.tabs.iter().position(|tab| {
                tab.key.source == source
                    && tab.key.symbol == symbol
                    && tab.key.provider_id == provider_id
                    && tab.key.timeframe == timeframe
            }) {
                self.activate_tab(index);
            } else {
                self.open_tab(source, symbol, provider_id, timeframe);
            }
        } else if let Some(index) = activate_tab {
            self.activate_tab(index);
        }
    }

    fn open_tab(
        &mut self,
        source: String,
        symbol: String,
        provider_id: Option<String>,
        timeframe: String,
    ) {
        let feed_id = self.next_feed_id;
        self.next_feed_id += 1;
        let price_tick_size = price_tick_size_from_catalog(
            &self.symbol_catalog,
            &source,
            &symbol,
            provider_id.as_deref(),
        );
        let key = self.make_feed_key(source, symbol, provider_id, timeframe);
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
            "Tab abierta; solicitando history y suscripción live",
        );
        if key.source == "coingecko"
            && let (Some(network), Some(pool_address)) = (&key.network, &key.pool_address)
        {
            self.logger.info(
                Some(feed_label(&key)),
                format!(
                    "Pool CoinGecko {network}:{pool_address} asociado al source-symbol para history y live"
                ),
            );
        }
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

    fn make_feed_key(
        &self,
        source: String,
        symbol: String,
        provider_id: Option<String>,
        timeframe: String,
    ) -> FeedKey {
        feed_key_from_catalog(&self.symbol_catalog, source, symbol, provider_id, timeframe)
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
            if self.active_tab != index {
                let tab = &mut self.tabs[index];
                while tab.bar_close_rx.try_recv().is_ok() {}
                tab.pending_bar_close_timestamps_ms.clear();
                tab.countdown_zero_timestamp_ms = None;
            }
            self.active_tab = index;
            self.active_feed_id
                .store(self.tabs[index].feed_id, Ordering::Relaxed);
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
            "Tab cerrada; cancelando feed y cálculo",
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
                while active_tab.bar_close_rx.try_recv().is_ok() {}
                active_tab.pending_bar_close_timestamps_ms.clear();
                active_tab.countdown_zero_timestamp_ms = None;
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
                format!("No se puede añadir {kind:?}: máximo de {MAX_CHARTS} Charts por pestaña"),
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
            format!("Chart añadido a esta pestaña: {kind:?}"),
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
            format!("Página de Charts cambiada a {} / {page_count}", page + 1),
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
                "Solicitando hasta {} Bars de history",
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
            "Chart cerrado en esta pestaña; cálculo actualizado",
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
        egui::Window::new("Estado y logs")
            .id(egui::Id::unique("ui-app-logs"))
            .open(&mut self.logs_open)
            .default_size([820.0, 420.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} entradas · límite {}", entries.len(), 500));
                    if ui.button("Limpiar").clicked() {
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
                                ui.monospace(format_elapsed(entry.elapsed_ms));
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

    fn show_strategy_dialog(&mut self, ctx: &egui::Context) {
        if !self.strategy_open {
            return;
        }

        let response =
            egui::Modal::new(egui::Id::unique("ui-strategy-dialog")).show(ctx, |ui| {
                ui.set_min_width(380.0);
                ui.heading(RichText::new("Strategy").color(TEXT));
                ui.add_space(8.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("1.").strong().color(LIME));
                    ui.label(
                        RichText::new(
                            "Mirar en 4h el squeeze y confirmar que queda camino por recorrer en el squeeze de 1h.",
                        )
                        .color(TEXT),
                    );
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("2.").strong().color(LIME));
                    ui.label(RichText::new("Mirar el ADX en 4h.").color(TEXT));
                });

                ui.add_space(12.0);
                if ui.button("Cerrar").clicked() {
                    self.strategy_open = false;
                }
            });

        if response.should_close() {
            self.strategy_open = false;
        }
    }

    fn open_stop_loss_dialog(&mut self, feed_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.feed_id == feed_id) else {
            return;
        };

        self.stop_loss_open = true;
        self.stop_loss_copied_price = None;
        self.logger
            .info(Some(feed_label(&tab.key)), "Diálogo de Stop Loss abierto");
    }

    fn show_initial_market_dialog(&mut self, ctx: &egui::Context) {
        if !self.initial_setup_open {
            return;
        }

        let symbol_catalog = self.symbol_catalog.clone();
        let mut selected_market = None;
        egui::Modal::new(egui::Id::unique("ui-initial-market-dialog")).show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.heading(RichText::new("Selecciona el mercado").color(TEXT));
            ui.label(
                RichText::new("Elige source, símbolo y timeframe para cargar el primer chart.")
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
            let choices = choices_for_source(&self.initial_source, &symbol_catalog);
            if source_changed {
                if let Some(choice) = choices.first() {
                    self.initial_symbol = choice.symbol.clone();
                    self.initial_provider_id = choice.provider_id.clone();
                } else {
                    self.initial_symbol.clear();
                    self.initial_provider_id = None;
                }
                self.initial_symbol_filter.clear();
            }

            let source_catalog_status = symbol_catalog.status_for_source(&self.initial_source);
            let selected_symbol_text = choices
                .iter()
                .find(|choice| {
                    choice_matches(
                        choice,
                        &self.initial_symbol,
                        self.initial_provider_id.as_deref(),
                    )
                })
                .map(|choice| choice_label(&self.initial_source, &symbol_catalog, choice))
                .unwrap_or_else(|| {
                    if self.initial_symbol.is_empty() && self.initial_source != "twelvedata" {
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
                    if self.initial_source != "twelvedata" {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.initial_symbol_filter)
                                .desired_width(220.0)
                                .hint_text("Filtrar símbolo"),
                        );
                    }
                    let query = self.initial_symbol_filter.trim();
                    egui::ScrollArea::vertical()
                        .max_height(280.0)
                        .show(ui, |ui| {
                            for choice in choices.iter().filter(|choice| {
                                contains_ascii_case_insensitive(
                                    &choice_label(&self.initial_source, &symbol_catalog, choice),
                                    query,
                                )
                            }) {
                                let is_selected = choice_matches(
                                    choice,
                                    &self.initial_symbol,
                                    self.initial_provider_id.as_deref(),
                                );
                                let label =
                                    choice_label(&self.initial_source, &symbol_catalog, choice);
                                if ui.selectable_label(is_selected, label).clicked() {
                                    self.initial_symbol = choice.symbol.clone();
                                    self.initial_provider_id = choice.provider_id.clone();
                                    ui.close();
                                }
                            }
                        });
                });

            if self.initial_source != "twelvedata" {
                ui.label(
                    RichText::new(catalog_status_message(
                        &self.initial_source,
                        source_catalog_status,
                    ))
                    .small()
                    .color(MUTED),
                );
            }

            egui::ComboBox::from_label("Timeframe")
                .selected_text(&self.initial_timeframe)
                .show_ui(ui, |ui| {
                    for timeframe in TIMEFRAME_OPTIONS {
                        ui.selectable_value(
                            &mut self.initial_timeframe,
                            timeframe.to_string(),
                            timeframe,
                        );
                    }
                });

            ui.add_space(12.0);
            let can_load = !self.initial_symbol.is_empty()
                && (self.initial_source == "twelvedata"
                    || (matches!(
                        source_catalog_status,
                        CatalogStatus::Ready | CatalogStatus::Stale
                    ) && choices.iter().any(|choice| {
                        choice_matches(
                            choice,
                            &self.initial_symbol,
                            self.initial_provider_id.as_deref(),
                        )
                    })));
            if ui
                .add_enabled(can_load, egui::Button::new("Cargar chart"))
                .clicked()
            {
                selected_market = Some((
                    self.initial_source.clone(),
                    self.initial_symbol.clone(),
                    self.initial_provider_id.clone(),
                    self.initial_timeframe.clone(),
                ));
            }
        });

        if let Some((source, symbol, provider_id, timeframe)) = selected_market {
            let key = self.make_feed_key(
                source.clone(),
                symbol.clone(),
                provider_id.clone(),
                timeframe.clone(),
            );
            self.initial_setup_open = false;
            self.logger.info(
                Some(feed_label(&key)),
                "Selección inicial de mercado confirmada",
            );
            self.open_tab(source, symbol, provider_id, timeframe);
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
                ui.heading(RichText::new("Calculadora de Stop Loss").color(TEXT));
                ui.add_space(8.0);

                if let Some((_, symbol, timeframe, Some(current_price))) = &active_feed {
                    ui.label(
                        RichText::new(format!("{symbol} · {timeframe} · Bar live")).color(MUTED),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Precio actual").color(MUTED));
                        ui.label(
                            RichText::new(format_market_price(*current_price))
                                .monospace()
                                .strong()
                                .color(TEXT),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Distancia Stop Loss").color(MUTED));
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
                                RichText::new(format!("Precio Stop Loss ({direction})"))
                                    .color(MUTED),
                            );
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&formatted_price)
                                        .size(24.0)
                                        .monospace()
                                        .strong()
                                        .color(Color32::RED),
                                );
                                if ui.button(format!("Copiar {direction}")).clicked() {
                                    copied_price = Some(formatted_price.clone());
                                }
                            });
                            let description = if direction == "long" {
                                "Calculado por debajo del precio actual."
                            } else {
                                "Calculado por encima del precio actual."
                            };
                            ui.label(RichText::new(description).small().color(MUTED));
                            if previous_copied_price.as_deref() == Some(formatted_price.as_str()) {
                                ui.label(
                                    RichText::new("Precio copiado al portapapeles")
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
                            "No hay una Bar live disponible para calcular el precio actual.",
                        )
                        .color(MUTED),
                    );
                }

                ui.add_space(12.0);
                if ui.button("Cerrar").clicked() {
                    close_dialog = true;
                }
            });

        if let Some(price) = copied_price {
            ctx.copy_text(price.clone());
            self.stop_loss_copied_price = Some(price.clone());
            if let Some((feed, _, _, _)) = active_feed {
                self.logger.info(
                    Some(feed),
                    format!("Precio Stop Loss {price} copiado al portapapeles"),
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
            FeedStatus::Loading => "Cargando".to_string(),
            FeedStatus::Connecting => "Conectando".to_string(),
            FeedStatus::Live => "En vivo".to_string(),
            FeedStatus::Disconnected => "Reconectando".to_string(),
            FeedStatus::Error(error) => format!("Error: {error}"),
        };

        if info_bar_visible {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&tab.key.source).small().color(MUTED));
                ui.heading(RichText::new(&tab.key.symbol).strong().color(TEXT));
                ui.label(
                    RichText::new(&tab.key.timeframe)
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
                            .color(status_color)
                            .small(),
                    );
                    ui.label(
                        RichText::new(format!("{} velas OHLCV", snapshot.bars.len()))
                            .color(MUTED)
                            .small(),
                    );
                });
            });

            ui.add_space(4.0);
            if let Some(last) = last {
                let change_color = if last.candle.is_bullish() { LIME } else { TEXT };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("O").color(MUTED).small());
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.open))
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("H").color(MUTED).small());
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.high))
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("L").color(MUTED).small());
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.low))
                            .color(TEXT)
                            .monospace(),
                    );
                    ui.label(RichText::new("C").color(MUTED).small());
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.close))
                            .color(change_color)
                            .monospace()
                            .strong(),
                    );
                    ui.label(RichText::new("VOL").color(MUTED).small());
                    ui.label(
                        RichText::new(format_exact_decimal(&last.exact.volume))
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
            ui.menu_button("Añadir Chart", |ui| {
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
                        RichText::new("Límite de 8 Charts por pestaña")
                            .small()
                            .color(MUTED),
                    );
                }
            });
            if ui
                .add_enabled(
                    tab.requested_history < crate::market::MAX_HISTORY_LIMIT,
                    egui::Button::new("Cargar 50 velas más"),
                )
                .on_hover_text("El feed admite hasta 1.500 velas por consulta")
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
                    egui::Button::new("‹").small(),
                )
                .on_hover_text("Página anterior")
                .clicked()
            {
                *action = Some(TabAction::SetChartPage {
                    feed_id: tab.feed_id,
                    page: tab.active_chart_page - 1,
                });
            }
            ui.label(
                RichText::new(format!(
                    "Página {} / {page_count}",
                    tab.active_chart_page + 1
                ))
                .small()
                .color(MUTED),
            );
            if ui
                .add_enabled(
                    tab.active_chart_page + 1 < page_count,
                    egui::Button::new("›").small(),
                )
                .on_hover_text("Página siguiente")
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
                            .color(countdown_color)
                            .monospace()
                            .strong(),
                    );
                    if let Some(seconds) = countdown {
                        response.on_hover_text(
                            "Tiempo restante según el timestamp de la última Bar y el timeframe de esta tab.",
                        );
                        if seconds > 0 {
                            ui.ctx().request_repaint_after(Duration::from_secs(1));
                        }
                    } else {
                        response.on_hover_text("Esperando la última Bar.");
                    }
                    ui.label(RichText::new("Cierre Bar").color(MUTED).small());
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
        let mut action = self.chart_page_keyboard_action(ui.ctx());
        let mut chart_area = None;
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
                        ui.heading(RichText::new("Sin gráficos abiertos").color(TEXT));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Usa «+» para elegir source, símbolo y timeframe.")
                                .color(MUTED),
                        );
                    });
                }
            });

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
        self.show_strategy_dialog(ui.ctx());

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
    if key.source == "coingecko"
        && let Some(provider_id) = &key.provider_id
    {
        return format!(
            "{}/{}/{} [{}]",
            key.source, key.symbol, key.timeframe, provider_id
        );
    }
    format!("{}/{}/{}", key.source, key.symbol, key.timeframe)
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

#[cfg(test)]
mod tests {
    use crate::charts::{Chart, ChartKind};

    use super::{
        ChartLayout, MAX_CHART_PAGES, MAX_CHARTS, add_chart_to_layout, bar_close_countdown_seconds,
        bar_close_timestamp_ms, calculate_stop_loss_prices, can_close_chart,
        catalog_status_message, chart_page_count, chart_page_for_chart_index, chart_page_range,
        chart_page_window_geometry, chart_window_geometry, choices_for_source,
        contains_ascii_case_insensitive, feed_key_from_catalog, format_countdown,
        format_market_price, price_tick_size_from_catalog, remove_chart_from_layout, source_label,
        source_options,
    };
    use crate::symbol_catalog::{
        CatalogLoadStatus, CatalogStatus, SourceCatalog, SymbolCatalog, SymbolMetadata,
    };
    use eframe::egui::{Rect, pos2};

    fn layout(ids: &[u64]) -> ChartLayout {
        ids.iter()
            .map(|id| Chart::new(*id, ChartKind::Main))
            .collect()
    }

    fn ids(chart_layout: &ChartLayout) -> Vec<u64> {
        chart_layout.iter().map(|chart| chart.id).collect()
    }

    fn catalog_with(
        binance_futures: SourceCatalog,
        coingecko: SourceCatalog,
    ) -> SymbolCatalog {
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
                        response_payload: None,
                    },
                ),
                ("coingecko".to_owned(), coingecko),
            ]
            .into(),
        }
    }

    #[test]
    fn symbol_choices_match_the_binance_ohlcv_feed() {
        let catalog = catalog_with(
            SourceCatalog {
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
                    market_cap: None,
                    provider_id: None,
                    network: None,
                    pool_address: None,
                    source_data: None,
                    price_tick_size: Some("0.05000000".to_owned()),
                    raw_payload: None,
                }]
                .into(),
                response_payload: None,
            },
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
        );
        assert_eq!(
            choices_for_source("binance-futures", &catalog)
                .iter()
                .map(|choice| choice.symbol.as_str())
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
                None,
                "1m".to_owned(),
            )
            .source,
            "binance-futures"
        );
        assert_eq!(
            price_tick_size_from_catalog(
                &catalog,
                "binance-futures",
                "BTCUSDT",
                None,
            )
            .as_deref(),
            Some("0.05000000")
        );
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "binance-spot".to_owned(),
                "BTCUSDT".to_owned(),
                None,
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
                ("CoinGecko".to_owned(), "coingecko".to_owned()),
                ("Twelve Data".to_owned(), "twelvedata".to_owned()),
            ]
        );
    }

    #[test]
    fn spot_catalog_choices_use_the_spot_feed_source() {
        let mut catalog = catalog_with(
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
        );
        catalog.sources.insert(
            "binance-spot".to_owned(),
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec!["BTCUSDT".to_owned(), "BTCUSDC".to_owned()].into(),
                records: vec![SymbolMetadata {
                    rank: Some(1),
                    symbol: "BTCUSDT".to_owned(),
                    market_cap: Some(100.0),
                    provider_id: Some("bitcoin".to_owned()),
                    network: None,
                    pool_address: None,
                    source_data: None,
                    price_tick_size: None,
                    raw_payload: None,
                }]
                .into(),
                response_payload: None,
            },
        );

        assert_eq!(
            choices_for_source("binance-spot", &catalog)
                .iter()
                .map(|choice| choice.symbol.as_str())
                .collect::<Vec<_>>(),
            vec!["BTCUSDT", "BTCUSDC"]
        );
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "binance-spot".to_owned(),
                "BTCUSDT".to_owned(),
                Some("bitcoin".to_owned()),
                "1m".to_owned(),
            )
            .source,
            "binance-spot"
        );
        assert!(
            feed_key_from_catalog(
                &catalog,
                "binance-spot".to_owned(),
                "BTCUSDT".to_owned(),
                Some("bitcoin".to_owned()),
                "1m".to_owned(),
            )
            .provider_id
            .is_none()
        );
    }

    #[test]
    fn symbol_choices_match_the_twelve_data_feed() {
        assert_eq!(
            choices_for_source("twelvedata", &SymbolCatalog::loading())
                .iter()
                .map(|choice| choice.symbol.as_str())
                .collect::<Vec<_>>(),
            vec!["EUR/USD"]
        );
        assert_eq!(source_label("twelvedata"), "Twelve Data");
    }

    #[test]
    fn symbol_choices_match_the_coingecko_catalog() {
        let symbol_payload = serde_json::json!({
            "rank": 1,
            "symbol": "WETHUSDC",
            "market_cap": 123.5,
            "provider_id": "wrapped-ether",
            "network": "eth",
            "pool_address": "0x1234",
            "source_data": {"coingecko_market": {"current_price": 1.5}},
        });
        let catalog = catalog_with(
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec!["WETHUSDC".to_owned(), "BTCUSDC".to_owned()].into(),
                records: vec![SymbolMetadata {
                    rank: Some(1),
                    symbol: "WETHUSDC".to_owned(),
                    market_cap: Some(123.5),
                    provider_id: Some("wrapped-ether".to_owned()),
                    network: Some("eth".to_owned()),
                    pool_address: Some("0x1234".to_owned()),
                    source_data: None,
                    price_tick_size: None,
                    raw_payload: Some(symbol_payload.clone()),
                }]
                .into(),
                response_payload: None,
            },
        );

        assert_eq!(
            choices_for_source("coingecko", &catalog)
                .iter()
                .map(|choice| choice.symbol.as_str())
                .collect::<Vec<_>>(),
            vec!["WETHUSDC", "BTCUSDC"]
        );
        assert_eq!(source_label("coingecko"), "CoinGecko");

        let feed_key = feed_key_from_catalog(
            &catalog,
            "coingecko".to_owned(),
            "WETHUSDC".to_owned(),
            Some("wrapped-ether".to_owned()),
            "1m".to_owned(),
        );
        assert_eq!(feed_key.provider_id.as_deref(), Some("wrapped-ether"));
        assert_eq!(feed_key.network.as_deref(), Some("eth"));
        assert_eq!(feed_key.pool_address.as_deref(), Some("0x1234"));
        assert_eq!(feed_key.symbol_metadata, Some(symbol_payload.to_string()));
    }

    #[test]
    fn duplicate_ticker_feed_uses_the_selected_provider_metadata() {
        let catalog = catalog_with(
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec!["DUP".to_owned(), "DUP".to_owned()].into(),
                records: vec![
                    SymbolMetadata {
                        rank: Some(1),
                        symbol: "DUP".to_owned(),
                        market_cap: Some(20.0),
                        provider_id: Some("first-coin".to_owned()),
                        network: Some("eth".to_owned()),
                        pool_address: Some("0xfirst".to_owned()),
                        source_data: None,
                        price_tick_size: None,
                        raw_payload: Some(serde_json::json!({"provider_id": "first-coin"})),
                    },
                    SymbolMetadata {
                        rank: Some(2),
                        symbol: "DUP".to_owned(),
                        market_cap: Some(10.0),
                        provider_id: Some("second-coin".to_owned()),
                        network: Some("base".to_owned()),
                        pool_address: Some("0xsecond".to_owned()),
                        source_data: None,
                        price_tick_size: None,
                        raw_payload: Some(serde_json::json!({"provider_id": "second-coin"})),
                    },
                ]
                .into(),
                response_payload: None,
            },
        );

        let feed_key = feed_key_from_catalog(
            &catalog,
            "coingecko".to_owned(),
            "DUP".to_owned(),
            Some("second-coin".to_owned()),
            "1m".to_owned(),
        );

        assert_eq!(feed_key.provider_id.as_deref(), Some("second-coin"));
        assert_eq!(feed_key.network.as_deref(), Some("base"));
        assert_eq!(feed_key.pool_address.as_deref(), Some("0xsecond"));
        assert_eq!(
            feed_key.symbol_metadata,
            Some(r#"{"provider_id":"second-coin"}"#.to_owned())
        );
    }

    #[test]
    fn catalog_symbols_keep_the_service_value_and_filter_without_normalizing_it() {
        let catalog = catalog_with(
            SourceCatalog {
                status: CatalogStatus::Loading,
                symbols: Vec::<String>::new().into(),
                records: Vec::new().into(),
                response_payload: None,
            },
            SourceCatalog {
                status: CatalogStatus::Ready,
                symbols: vec!["FIGR_HELOC".to_owned()].into(),
                records: Vec::new().into(),
                response_payload: None,
            },
        );
        let choice = choices_for_source("coingecko", &catalog)[0].clone();

        assert_eq!(choice.symbol, "FIGR_HELOC");
        assert!(contains_ascii_case_insensitive(&choice.symbol, "figr"));
        assert_eq!(choice.symbol, "FIGR_HELOC");
        assert_eq!(
            feed_key_from_catalog(
                &catalog,
                "coingecko".to_owned(),
                choice.symbol,
                choice.provider_id,
                "4h".to_owned(),
            )
            .symbol,
            "FIGR_HELOC"
        );
    }

    #[test]
    fn catalog_sources_have_no_static_symbol_fallback_when_empty() {
        assert!(
            choices_for_source("binance-futures", &SymbolCatalog::loading()).is_empty()
        );
        assert!(choices_for_source("coingecko", &SymbolCatalog::loading()).is_empty());

        let sources = source_options(&SymbolCatalog::loading());
        assert!(
            sources
                .iter()
                .any(|(_, source)| source == "binance-futures")
        );
        assert!(sources.iter().any(|(_, source)| source == "coingecko"));
    }

    #[test]
    fn empty_coingecko_catalog_points_to_the_symbols_service() {
        assert!(catalog_status_message("coingecko", CatalogStatus::Empty).contains("symbols"));
        assert!(
            catalog_status_message("coingecko", CatalogStatus::Unavailable)
                .contains("UI_SYMBOLS_URL")
        );
    }

    #[test]
    fn initial_catalog_load_shows_a_loading_message() {
        let catalog = SymbolCatalog::loading();

        assert!(
            catalog_status_message("coingecko", catalog.status_for_source("coingecko"))
                .contains("Consultando")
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
