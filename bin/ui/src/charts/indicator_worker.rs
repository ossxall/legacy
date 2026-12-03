use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::Receiver,
    },
    thread,
};

use eframe::egui;
use tokio::sync::watch;

use crate::{app_log::AppLogger, market::ChartSnapshot};

use super::{Chart, ChartIndicatorData, ChartKind, IndicatorSnapshot, RsiIndicatorData};

pub struct IndicatorWorkerConfig {
    pub feed_id: u64,
    pub snapshot_rx: watch::Receiver<Arc<ChartSnapshot>>,
    pub chart_plan_rx: watch::Receiver<Arc<[Chart]>>,
    pub update_rx: Receiver<()>,
    pub indicator_tx: watch::Sender<Arc<IndicatorSnapshot>>,
    pub egui_ctx: egui::Context,
    pub active_feed_id: Arc<AtomicU64>,
    pub feed: String,
    pub logger: AppLogger,
}

pub fn spawn_indicator_worker(config: IndicatorWorkerConfig) -> thread::JoinHandle<()> {
    let IndicatorWorkerConfig {
        feed_id,
        snapshot_rx,
        chart_plan_rx,
        update_rx,
        indicator_tx,
        egui_ctx,
        active_feed_id,
        feed,
        logger,
    } = config;
    thread::Builder::new()
        .name(format!("chart-indicators-{feed_id}"))
        .spawn(move || {
            let mut adx_error_active = false;
            let mut squeeze_error_active = false;
            while update_rx.recv().is_ok() {
                // The watch channels keep only the latest snapshot and plan.
                while matches!(update_rx.try_recv(), Ok(())) {}
                let snapshot = Arc::clone(&snapshot_rx.borrow());
                let chart_plan = Arc::clone(&chart_plan_rx.borrow());

                let mut kinds = Vec::new();
                for chart in chart_plan.iter() {
                    if !kinds.contains(&chart.kind) {
                        kinds.push(chart.kind);
                    }
                }
                let mut charts = kinds
                    .into_iter()
                    .filter(|kind| *kind != ChartKind::Rsi)
                    .map(|kind| (kind, kind.calculate_indicators(&snapshot)))
                    .collect::<std::collections::HashMap<_, _>>();
                if chart_plan.iter().any(|chart| chart.kind == ChartKind::Rsi) {
                    let rsi = match charts.get(&ChartKind::Main) {
                        Some(ChartIndicatorData::Main(main)) => RsiIndicatorData {
                            points: Arc::clone(&main.rsi),
                        },
                        _ => match ChartKind::Rsi.calculate_indicators(&snapshot) {
                            ChartIndicatorData::Rsi(rsi) => rsi,
                            _ => unreachable!("RSI calculation must return RSI data"),
                        },
                    };
                    charts.insert(ChartKind::Rsi, ChartIndicatorData::Rsi(rsi));
                }

                if let Some(ChartIndicatorData::Adx(data)) = charts.get(&ChartKind::Adx) {
                    if let Some(error) = &data.error {
                        if !adx_error_active {
                            logger.warning(
                                Some(feed.clone()),
                                format!("No se pudo calcular ADX: {error}"),
                            );
                            adx_error_active = true;
                        }
                    } else if adx_error_active {
                        logger.info(Some(feed.clone()), "El cálculo de ADX se recuperó");
                        adx_error_active = false;
                    }
                }
                if let Some(ChartIndicatorData::Squeeze(data)) = charts.get(&ChartKind::Squeeze) {
                    if let Some(error) = &data.error {
                        if !squeeze_error_active {
                            logger.warning(
                                Some(feed.clone()),
                                format!("No se pudo calcular Squeeze: {error}"),
                            );
                            squeeze_error_active = true;
                        }
                    } else if squeeze_error_active {
                        logger.info(Some(feed.clone()), "El cálculo de Squeeze se recuperó");
                        squeeze_error_active = false;
                    }
                }

                indicator_tx.send_replace(Arc::new(IndicatorSnapshot {
                    source_generation: snapshot.generation,
                    charts,
                }));
                if active_feed_id.load(Ordering::Relaxed) == feed_id {
                    egui_ctx.request_repaint();
                }
            }
        })
        .expect("failed to start chart indicator worker")
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, atomic::AtomicU64, mpsc};

    use eframe::egui;
    use tokio::sync::watch;

    use crate::{
        charts::{Chart, ChartIndicatorData, ChartKind, IndicatorSnapshot},
        market::ChartSnapshot,
    };

    use super::{IndicatorWorkerConfig, spawn_indicator_worker};

    #[test]
    fn worker_publishes_indicator_results_for_the_tab_chart_plan() {
        let (snapshot_tx, snapshot_rx) = watch::channel(Arc::new(ChartSnapshot::default()));
        let (plan_tx, plan_rx) = watch::channel(Arc::<[Chart]>::from([
            Chart::new(1, ChartKind::Main),
            Chart::new(2, ChartKind::Adx),
            Chart::new(3, ChartKind::Rsi),
            Chart::new(4, ChartKind::Squeeze),
        ]));
        let (signal_tx, signal_rx) = mpsc::sync_channel(1);
        let (indicator_tx, indicator_rx) = watch::channel(Arc::new(IndicatorSnapshot::default()));
        let worker = spawn_indicator_worker(IndicatorWorkerConfig {
            feed_id: 7,
            snapshot_rx,
            chart_plan_rx: plan_rx,
            update_rx: signal_rx,
            indicator_tx,
            egui_ctx: egui::Context::default(),
            active_feed_id: Arc::new(AtomicU64::new(0)),
            feed: "binance/BTCUSDT/1m".to_owned(),
            logger: crate::app_log::AppLogger::new(egui::Context::default()),
        });

        signal_tx.send(()).unwrap();
        drop(signal_tx);
        drop(snapshot_tx);
        drop(plan_tx);
        worker.join().unwrap();

        let result = indicator_rx.borrow();
        assert_eq!(result.source_generation, 0);
        assert!(matches!(
            result.charts.get(&ChartKind::Main),
            Some(ChartIndicatorData::Main(_))
        ));
        assert!(matches!(
            result.charts.get(&ChartKind::Adx),
            Some(ChartIndicatorData::Adx(_))
        ));
        assert!(matches!(
            result.charts.get(&ChartKind::Rsi),
            Some(ChartIndicatorData::Rsi(_))
        ));
        assert!(matches!(
            result.charts.get(&ChartKind::Squeeze),
            Some(ChartIndicatorData::Squeeze(_))
        ));
        assert_eq!(result.charts.len(), 4);
    }
}
