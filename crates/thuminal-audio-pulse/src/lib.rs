//! Linux 의 소리. PulseAudio 프로토콜로 말하고, PipeWire(pipewire-pulse)도 같은 소켓으로 받는다.
//! 시스템 라이브러리를 부르지 않아 설치본에 더할 것이 없다.
#![cfg(target_os = "linux")]

use std::ffi::CString;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::executor::block_on;
use pulseaudio::protocol::stream::{BufferAttr, StreamFlags};
use pulseaudio::protocol::{self, ChannelMap, ChannelVolume, PlaybackStreamParams, RecordStreamParams, SampleFormat, SampleSpec};
use pulseaudio::{AsPlaybackSource, Client, PlaybackStream, RecordStream};
use thuminal_screen_core::sound::{AudioOutput, CHANNELS, Fill};
use thuminal_screen_core::{AUDIO_RATE, AudioCapture, AudioSource, Result, ScreenError};
use tracing::{debug, info};

/// 기본 출력 장치가 바뀌었는지, 소리 서버가 살아 있는지 보는 틈
const FOLLOW: Duration = Duration::from_secs(1);
const FORMAT: SampleSpec = SampleSpec { format: SampleFormat::Float32Le, channels: CHANNELS as u8, sample_rate: AUDIO_RATE };

/// `ms` 만큼의 바이트 수
const fn bytes(ms: u32) -> u32 {
    AUDIO_RATE / 1000 * ms * CHANNELS as u32 * 4
}

/// 소리 서버 하나
#[derive(Debug, Clone, Default)]
pub struct Pulse {
    /// 비었으면 이 사용자의 서버
    socket: Option<PathBuf>,
}

impl Pulse {
    /// 이 사용자의 소리 서버
    pub fn new() -> Self {
        Self::default()
    }

    /// 이 소켓의 소리 서버 (시험용)
    pub fn at(socket: PathBuf) -> Self {
        Self { socket: Some(socket) }
    }

    fn socket(&self) -> Option<PathBuf> {
        // 데몬이 로그인 셸 밖에서 떴으면 환경 변수가 비어 있다
        let usual = || std::fs::metadata("/proc/self").map(|m| PathBuf::from(format!("/run/user/{}/pulse/native", m.uid()))).ok().filter(|p| p.exists());
        // 서버를 정해 두었으면 그것만 쓴다. 없다고 다른 서버의 소리를 잡으면 안 된다
        let chosen = std::env::var_os("PULSE_SERVER").is_some_and(|v| !v.is_empty());
        self.socket.clone().or_else(pulseaudio::socket_path_from_env).or_else(|| if chosen { None } else { usual() })
    }

    /// 소리 서버가 떠 있는가
    pub fn found(&self) -> bool {
        self.socket().is_some()
    }

    fn connect(&self) -> Result<Client> {
        let missing = || ScreenError::Unavailable("이 컴퓨터에서 소리 서버(PulseAudio · PipeWire)를 찾지 못했어요".into());
        let socket = UnixStream::connect(self.socket().ok_or_else(missing)?).map_err(ScreenError::other)?;
        // 서버는 길이가 256 이 아닌 쿠키를 받으면 연결을 닫는다. 쿠키가 없어도 되는 서버(같은 사용자)에도 채워 보낸다
        let cookie = pulseaudio::cookie_path_from_env().and_then(|p| std::fs::read(p).ok()).filter(|c| c.len() == 256).unwrap_or_else(|| vec![0; 256]);
        Client::new_unix(c"thuminal", socket, Some(cookie)).map_err(ScreenError::other)
    }
}

impl AudioSource for Pulse {
    fn open(&self) -> Result<Box<dyn AudioCapture>> {
        Ok(Box::new(Listening { now: Some(Tap::open(self)?), server: self.clone(), checked: Instant::now(), pcm: Vec::new() }))
    }
}

/// 출력 장치 하나를 엿듣는 것
struct Tap {
    client: Client,
    sink: Option<CString>,
    pcm: Receiver<Vec<f32>>,
    _stream: RecordStream,
}

impl Tap {
    fn open(server: &Pulse) -> Result<Self> {
        let client = server.connect()?;
        let sink = block_on(client.server_info()).map_err(ScreenError::other)?.default_sink_name;
        let named = sink.clone().unwrap_or_else(|| protocol::DEFAULT_SINK.to_owned());
        let monitor = block_on(client.sink_info_by_name(named)).map_err(ScreenError::other)?.monitor_source_name;
        let (tx, pcm) = mpsc::channel();
        let params = RecordStreamParams {
            sample_spec: FORMAT,
            channel_map: ChannelMap::stereo(),
            source_name: Some(monitor.ok_or_else(|| ScreenError::Unavailable("이 출력 장치의 소리는 잡을 수 없어요".into()))?),
            buffer_attr: BufferAttr { max_length: u32::MAX, fragment_size: bytes(10), ..Default::default() },
            // 장치가 바뀌면 우리가 새 장치로 다시 붙는다. 소리가 없을 때 장치가 쉬는 것은 막지 않는다
            flags: StreamFlags { adjust_latency: true, no_move: true, no_inhibit_auto_suspend: true, ..Default::default() },
            cvolume: Some(ChannelVolume::norm(CHANNELS as u8)),
            ..Default::default()
        };
        let heard = move |b: &[u8]| {
            let _ = tx.send(b.as_chunks::<4>().0.iter().map(|s| f32::from_le_bytes(*s)).collect());
        };
        let stream = block_on(client.create_record_stream(params, heard)).map_err(ScreenError::other)?;
        info!(event = "audio_tap", sink = ?sink);
        Ok(Self { client, sink, pcm, _stream: stream })
    }

    /// 아직 기본 출력 장치를 듣고 있다
    fn current(&self) -> bool {
        block_on(self.client.server_info()).is_ok_and(|i| i.default_sink_name == self.sink)
    }
}

struct Listening {
    server: Pulse,
    now: Option<Tap>,
    checked: Instant,
    pcm: Vec<f32>,
}

impl AudioCapture for Listening {
    fn next(&mut self, timeout: Duration) -> Result<Option<&[f32]>> {
        if self.checked.elapsed() >= FOLLOW {
            self.checked = Instant::now();
            if !self.now.as_ref().is_some_and(Tap::current) {
                self.now = None;
                self.now = Tap::open(&self.server).inspect_err(|e| debug!(event = "audio_tap_failed", error = %e)).ok();
            }
        }
        let Some(tap) = &self.now else {
            std::thread::sleep(timeout);
            return Ok(None);
        };
        match tap.pcm.recv_timeout(timeout) {
            Ok(pcm) => {
                self.pcm = pcm;
                Ok(Some(&self.pcm))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                self.now = None;
                Ok(None)
            }
        }
    }
}

impl AudioOutput for Pulse {
    fn play(&self, fill: Fill) -> Box<dyn Send> {
        let (stop, stopped) = mpsc::channel::<()>();
        let (server, fill) = (self.clone(), Arc::new(Mutex::new(fill)));
        std::thread::spawn(move || {
            let mut now: Option<(Client, PlaybackStream)> = None;
            loop {
                if !now.as_ref().is_some_and(|(c, _)| block_on(c.server_info()).is_ok()) {
                    now = speak(&server, fill.clone()).inspect_err(|e| debug!(event = "audio_play_failed", error = %e)).ok();
                }
                if stopped.recv_timeout(FOLLOW) != Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
        });
        Box::new(stop)
    }
}

/// 기본 출력 장치로 튼다. 장치가 바뀌면 소리 서버가 옮겨 준다
fn speak(server: &Pulse, fill: Arc<Mutex<Fill>>) -> Result<(Client, PlaybackStream)> {
    let client = server.connect()?;
    let params = PlaybackStreamParams {
        sample_spec: FORMAT,
        channel_map: ChannelMap::stereo(),
        sink_name: Some(protocol::DEFAULT_SINK.to_owned()),
        // 40ms 로 줄이면 바쁜 컴퓨터에서 자주 끊긴다
        buffer_attr: BufferAttr { max_length: u32::MAX, target_length: bytes(60), pre_buffering: bytes(20), minimum_request_length: bytes(10), ..Default::default() },
        flags: StreamFlags { adjust_latency: true, ..Default::default() },
        cvolume: Some(ChannelVolume::norm(CHANNELS as u8)),
        ..Default::default()
    };
    let mut params = params;
    params.props.set(protocol::Prop::MediaName, c"원격 제어");
    let mut pcm = Vec::new();
    let more = move |out: &mut [u8]| {
        let (pieces, _) = out.as_chunks_mut::<4>();
        pcm.resize(pieces.len(), 0.0);
        fill.lock().unwrap()(&mut pcm);
        for (o, s) in pieces.iter_mut().zip(&pcm) {
            *o = s.to_le_bytes();
        }
        pieces.len() * 4
    };
    let stream = block_on(client.create_playback_stream(params, more.as_playback_source())).map_err(ScreenError::other)?;
    Ok((client, stream))
}
