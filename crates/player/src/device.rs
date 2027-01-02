//! The sound card, through cpal. The only part that tests cannot listen to.

use std::time::Duration;

use cpal::{
    BufferSize, Device, ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::control::{Seat, Speaker, Stream};

/// The system's default output.
pub struct SoundCard;

impl Stream for cpal::Stream {}

fn said(e: cpal::Error) -> String {
    match e.kind() {
        ErrorKind::DeviceBusy => "The sound device is used by another program.".into(),
        ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => {
            "There is no sound device. Connect one, or choose one in the system settings.".into()
        }
        ErrorKind::PermissionDenied => {
            "The system does not allow the use of the sound device.".into()
        }
        _ => format!("The sound device does not work: {e}"),
    }
}

impl Speaker for SoundCard {
    fn open(&self, seat: Seat) -> Result<Box<dyn Stream>, String> {
        let device = cpal::default_host().default_output_device().ok_or(
            "There is no sound device. Connect one, or choose one in the system settings.",
        )?;
        let offered = device.default_output_config().map_err(said)?;
        let config = StreamConfig {
            channels: offered.channels(),
            sample_rate: offered.sample_rate(),
            buffer_size: BufferSize::Default,
        };
        let stream = match offered.sample_format() {
            SampleFormat::F32 => start::<f32>(&device, config, seat),
            SampleFormat::F64 => start::<f64>(&device, config, seat),
            SampleFormat::I16 => start::<i16>(&device, config, seat),
            SampleFormat::I24 => start::<cpal::I24>(&device, config, seat),
            SampleFormat::I32 => start::<i32>(&device, config, seat),
            SampleFormat::U8 => start::<u8>(&device, config, seat),
            SampleFormat::U16 => start::<u16>(&device, config, seat),
            other => {
                return Err(format!(
                    "The sound device wants {other}, which dj-organizer cannot make."
                ));
            }
        };
        let stream = stream.map_err(said)?;
        stream.play().map_err(said)?;
        Ok(Box::new(stream))
    }
}

fn start<T: SizedSample + FromSample<f32> + Send + 'static>(
    device: &Device,
    config: StreamConfig,
    mut seat: Seat,
) -> Result<cpal::Stream, cpal::Error> {
    seat.set_rate(config.sample_rate);
    let rate = f64::from(config.sample_rate.max(1));
    let alarm = seat.alarm();
    let channels = usize::from(config.channels).max(1);
    let mut stereo = [0.0f32; 512];
    device.build_output_stream(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            let time = info.timestamp();
            let wait = time.playback.duration_since(time.callback);
            // Nonsense from a driver counts as no delay.
            let wait = wait.min(Duration::from_secs(1));
            let mut done = 0;
            for part in out.chunks_mut(channels * stereo.len() / 2) {
                let frames = part.len() / channels;
                done += frames;
                seat.due_in(wait + Duration::from_secs_f64(done as f64 / rate));
                seat.render(&mut stereo[..frames * 2]);
                for (out, x) in part.chunks_mut(channels).zip(stereo.as_chunks().0) {
                    spread(out, *x);
                }
            }
        },
        move |e: cpal::Error| match e.kind() {
            // The sound goes on.
            ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            _ => alarm.raise(said(e)),
        },
        None,
    )
}

/// Left and right go to the first two channels; one channel gets both.
fn spread<T: SizedSample + FromSample<f32>>(out: &mut [T], x: [f32; 2]) {
    match out {
        [one] => *one = T::from_sample((x[0] + x[1]) / 2.0),
        [left, right, rest @ ..] => {
            *left = T::from_sample(x[0]);
            *right = T::from_sample(x[1]);
            rest.fill(T::EQUILIBRIUM);
        }
        [] => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_reach_every_kind_of_device() {
        let mut one = [0i16];
        spread(&mut one, [1.0, -1.0]);
        assert_eq!(one, [0]);
        let mut four = [9.0f32; 4];
        spread(&mut four, [0.5, -0.25]);
        assert_eq!(four, [0.5, -0.25, 0.0, 0.0]);
        let mut unsigned = [0u8; 3];
        spread(&mut unsigned, [0.0, 1.0]);
        assert_eq!(unsigned, [128, 255, 128]);
    }
}
