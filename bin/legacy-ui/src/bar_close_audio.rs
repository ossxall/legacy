use std::{collections::HashMap, io::Cursor};

use rodio::{
    Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, buffer::SamplesBuffer,
    decoder::DecoderError, source::Source,
};

use crate::app_log::AppLogger;

const BELL_WAV: &[u8] = include_bytes!("assets/bell.wav");
const BELL_VOLUME: f32 = 0.5;

#[derive(Default)]
pub(crate) struct BarCloseAudioController {
    output: Option<MixerDeviceSink>,
    players: HashMap<u64, Player>,
    bell: Option<SamplesBuffer>,
    bell_unavailable: bool,
    output_unavailable: bool,
}

impl BarCloseAudioController {
    pub(crate) fn prepare(&mut self, feed_id: u64, feed: &str, logger: &AppLogger) {
        if self.bell.is_some() && self.output.is_some() && self.players.contains_key(&feed_id) {
            return;
        }
        self.decode_bell(feed, logger);
        self.ensure_output(feed, logger, false);
        if let Some(output) = self.output.as_ref() {
            self.players
                .entry(feed_id)
                .or_insert_with(|| Player::connect_new(output.mixer()));
        }
    }

    pub(crate) fn play_close_bell(&mut self, feed_id: u64, feed: &str, logger: &AppLogger) {
        self.decode_bell(feed, logger);
        self.ensure_output(feed, logger, true);
        let (Some(output), Some(bell)) = (self.output.as_ref(), self.bell.as_ref()) else {
            return;
        };
        let player = self
            .players
            .entry(feed_id)
            .or_insert_with(|| Player::connect_new(output.mixer()));
        player.set_volume(BELL_VOLUME);
        player.append(bell.clone());
        player.play();
        logger.info(Some(feed.to_string()), "Campana emitida por cierre de Bar");
    }

    fn decode_bell(&mut self, feed: &str, logger: &AppLogger) {
        if self.bell.is_some() || self.bell_unavailable {
            return;
        }
        match decode_bell() {
            Ok(bell) => self.bell = Some(bell),
            Err(error) => {
                self.bell_unavailable = true;
                logger.error(
                    Some(feed.to_string()),
                    format!("No se pudo decodificar src/assets/bell.wav: {error}"),
                );
            }
        }
    }

    fn ensure_output(&mut self, feed: &str, logger: &AppLogger, retry: bool) {
        if self.output.is_some() || (self.output_unavailable && !retry) {
            return;
        }
        match DeviceSinkBuilder::open_default_sink() {
            Ok(output) => {
                self.output = Some(output);
                if self.output_unavailable {
                    logger.info(
                        Some(feed.to_string()),
                        "Salida de audio disponible; campana de cierre reactivada",
                    );
                }
                self.output_unavailable = false;
            }
            Err(error) => {
                if !self.output_unavailable {
                    logger.warning(
                        Some(feed.to_string()),
                        format!("No se pudo iniciar la campana de cierre de Bar: {error}"),
                    );
                }
                self.output_unavailable = true;
            }
        }
    }

    pub(crate) fn remove_feed(&mut self, feed_id: u64) {
        self.players.remove(&feed_id);
    }
}

fn decode_bell() -> Result<SamplesBuffer, DecoderError> {
    let decoder = Decoder::try_from(Cursor::new(BELL_WAV))?;
    let channels = decoder.channels();
    let sample_rate = decoder.sample_rate();
    Ok(SamplesBuffer::new(
        channels,
        sample_rate,
        decoder.collect::<Vec<_>>(),
    ))
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, time::Duration};

    use rodio::{Decoder, Source};

    use super::{BELL_WAV, decode_bell};

    #[test]
    fn bundled_bell_wav_decodes_and_has_a_known_duration() {
        let bell =
            Decoder::try_from(Cursor::new(BELL_WAV)).expect("bundled bell WAV should decode");
        assert!(bell.total_duration().is_some());
        assert!(
            bell.take_duration(Duration::from_secs(1))
                .any(|sample| sample.abs() > 0.001)
        );

        let decoded = decode_bell().expect("bell should be fully decodable");
        assert!(decoded.total_duration().is_some());
    }
}
