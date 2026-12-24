//! 상대 컴퓨터의 소리 틀기. 네트워크 스레드가 넣고 소리 장치가 꺼내 간다.

use std::sync::{Arc, Mutex};

use thuminal_audio_opus::Opus;
use thuminal_screen_core::sound::{AudioCodec, AudioOutput, Jitter, Packet};

pub struct Speaker {
    output: Arc<dyn AudioOutput>,
    jitter: Arc<Mutex<Option<Jitter>>>,
    playing: Mutex<Option<Box<dyn Send>>>,
}

impl Speaker {
    pub fn new(output: Arc<dyn AudioOutput>) -> Self {
        Self { output, jitter: Default::default(), playing: Default::default() }
    }

    pub fn start(&self) {
        let decoder = match Opus.decoder() {
            Ok(d) => d,
            Err(e) => return tracing::warn!(event = "sound_failed", error = %e),
        };
        *self.jitter.lock().unwrap() = Some(Jitter::new(decoder));
        let jitter = self.jitter.clone();
        let fill = move |out: &mut [f32]| match &mut *jitter.lock().unwrap() {
            Some(j) => j.pull(out),
            None => out.fill(0.0),
        };
        *self.playing.lock().unwrap() = Some(self.output.play(Box::new(fill)));
    }

    pub fn stop(&self) {
        self.playing.lock().unwrap().take();
        self.jitter.lock().unwrap().take();
    }

    pub fn push(&self, p: &Packet) {
        if let Some(j) = &mut *self.jitter.lock().unwrap()
            && let Err(e) = j.push(p)
        {
            tracing::debug!(event = "bad_sound", error = %e);
        }
    }
}
