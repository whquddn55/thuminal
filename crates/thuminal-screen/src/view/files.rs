//! 끌어 놓은 파일을 상대 컴퓨터로 보내기: 받을 자리 고르기와 진행 상황.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind, Ui, vec2};
use thuminal_screen_core::files::{Place, Progress, Sending};
use thuminal_screen_core::viewer::Viewer;
use winit::window::{Window, WindowId};

use super::bar::{BACK, BLUE, DIM, EDGE, GREEN, LINE, RED, TEXT};
use super::pointer;

/// 다 보낸 것을 보여 두는 시간. 잘못된 것은 까닭을 읽을 만큼 더 둔다
const SHOW_DONE: Duration = Duration::from_secs(4);
const SHOW_FAILED: Duration = Duration::from_secs(12);
/// 끄는 동안 포인터를 따라가는 간격
pub const FOLLOW: Duration = Duration::from_millis(33);
const PLACES: [(Place, &str); 2] = [(Place::Downloads, "다운로드"), (Place::Desktop, "바탕 화면")];

/// 창 위로 끌고 온 것
struct Hover {
    window: WindowId,
    count: usize,
    first: String,
    place: Place,
}

struct Job {
    id: u64,
    label: String,
    place: Place,
    state: State,
    /// 버리면 멈춘다
    _sending: Sending,
}

enum State {
    Moving { done: u64, total: u64, speed: Speed },
    Ended { text: String, ok: bool, until: Instant },
}

/// 최근 속도 (바이트/초)
#[derive(Default)]
struct Speed {
    last: Option<(Instant, u64)>,
    rate: Option<f64>,
}

impl Speed {
    fn add(&mut self, done: u64) {
        let now = Instant::now();
        let Some((at, was)) = self.last else {
            self.last = Some((now, done));
            return;
        };
        let took = now.duration_since(at).as_secs_f64();
        if took >= 0.5 {
            let rate = done.saturating_sub(was) as f64 / took;
            // 숫자가 떨리지 않게 앞의 값과 섞는다
            self.rate = Some(self.rate.map_or(rate, |r| r * 0.6 + rate * 0.4));
            self.last = Some((now, done));
        }
    }
}

#[derive(Default)]
pub struct Files {
    hover: Option<Hover>,
    /// 놓은 파일은 하나씩 온다. 모아서 한 번에 보낸다
    dropped: Vec<PathBuf>,
    place: Option<Place>,
    jobs: Vec<Job>,
    next: u64,
}

impl Files {
    pub fn enter(&mut self, window: &Window, path: PathBuf) {
        let place = place_at(window);
        match &mut self.hover {
            Some(h) if h.window == window.id() => h.count += 1,
            _ => self.hover = Some(Hover { window: window.id(), count: 1, first: name(&path), place }),
        }
        window.request_redraw();
    }

    pub fn leave(&mut self) {
        self.hover = None;
    }

    pub fn hovering(&self) -> Option<WindowId> {
        self.hover.as_ref().map(|h| h.window)
    }

    /// 끄는 동안 어느 자리 위인지 다시 본다. 바뀌었으면 참
    pub fn follow(&mut self, window: &Window) -> bool {
        let Some(h) = self.hover.as_mut().filter(|h| h.window == window.id()) else { return false };
        let place = place_at(window);
        std::mem::replace(&mut h.place, place) != place
    }

    pub fn dropped(&mut self, window: &Window, path: PathBuf) {
        self.place = Some(place_at(window));
        self.dropped.push(path);
        self.hover = None;
    }

    /// 놓은 것이 있으면 꺼낸다
    pub fn take(&mut self) -> Option<(Vec<PathBuf>, Place)> {
        let place = self.place.take()?;
        Some((std::mem::take(&mut self.dropped), place))
    }

    pub fn send(&mut self, viewer: &Viewer, paths: Vec<PathBuf>, place: Place) {
        let Some(first) = paths.first().map(|p| name(p)) else { return };
        let label = if paths.len() > 1 { format!("{first} 외 {}개", paths.len() - 1) } else { first };
        self.next += 1;
        let sending = viewer.send_files(self.next, paths, place);
        self.jobs.push(Job { id: self.next, label, place, state: State::Moving { done: 0, total: 0, speed: Speed::default() }, _sending: sending });
    }

    pub fn progress(&mut self, id: u64, p: Progress) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else { return };
        let end = |text, ok, show| State::Ended { text, ok, until: Instant::now() + show };
        match (p, &mut job.state) {
            (Progress::Moving { done: d, total: t }, State::Moving { done, total, speed }) => {
                speed.add(d);
                (*done, *total) = (d, t);
            }
            (Progress::Moving { .. }, State::Ended { .. }) => {}
            (Progress::Done { names }, _) => {
                // 같은 이름이 있어 바뀌었으면 바뀐 이름을 보인다
                if let [only] = &names[..] {
                    job.label.clone_from(only);
                }
                job.state = end(format!("{}에 넣었어요", place_name(job.place)), true, SHOW_DONE);
            }
            (Progress::Failed(why), _) => job.state = end(why, false, SHOW_FAILED),
        }
    }

    /// 보내는 중인 것이 있다
    pub fn busy(&self) -> bool {
        self.jobs.iter().any(|j| matches!(j.state, State::Moving { .. }))
    }

    /// 치우거나, 보내는 중이면 그만둔다
    pub fn dismiss(&mut self, id: u64) {
        self.jobs.retain(|j| j.id != id);
    }

    /// 다 본 것을 치운다. 치운 것이 있는지와, 다음에 치울 때
    pub fn sweep(&mut self) -> (bool, Option<Instant>) {
        let (now, before) = (Instant::now(), self.jobs.len());
        self.jobs.retain(|j| !matches!(j.state, State::Ended { until, .. } if until <= now));
        let next = self.jobs.iter().filter_map(|j| if let State::Ended { until, .. } = j.state { Some(until) } else { None }).min();
        (self.jobs.len() != before, next)
    }

    /// 끌고 온 것이 있으면 받을 자리를, 보내는 것이 있으면 진행 상황을 그린다. 진행 상황이 차지한 자리와 누른 [치우기]를 돌려준다
    pub fn draw(&self, ui: &mut Ui, window: WindowId, to: &str, can: Result<(), &str>, top: f32) -> (Option<Rect>, Option<u64>) {
        if let Some(h) = self.hover.as_ref().filter(|h| h.window == window) {
            zones(ui, h, to, can, top);
        }
        if self.jobs.is_empty() {
            return (None, None);
        }
        let mut dismissed = None;
        let area = egui::Area::new(egui::Id::unique("files")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0)).order(egui::Order::Foreground);
        let r = area.show(ui.ctx(), |ui| {
            Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(10).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
                ui.set_width(280.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                for (n, job) in self.jobs.iter().enumerate() {
                    if n > 0 {
                        ui.add_space(8.0);
                    }
                    if row(ui, job) {
                        dismissed = Some(job.id);
                    }
                }
            });
        });
        (Some(r.response.rect), dismissed)
    }
}

/// 창을 반으로 갈라 왼쪽은 다운로드, 오른쪽은 바탕 화면이다. 포인터를 알 수 없으면 다운로드
fn place_at(window: &Window) -> Place {
    match pointer::inside(window) {
        Some((x, _)) if x > f64::from(window.inner_size().width) / 2.0 => Place::Desktop,
        _ => Place::Downloads,
    }
}

fn place_name(place: Place) -> &'static str {
    PLACES.iter().find(|(p, _)| *p == place).map_or("", |(_, n)| n)
}

fn name(path: &std::path::Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

fn zones(ui: &mut Ui, h: &Hover, to: &str, can: Result<(), &str>, top: f32) {
    let mut screen = ui.max_rect();
    screen.min.y += top;
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop")));
    p.rect_filled(screen, 0.0, Color32::from_black_alpha(170));
    let what = if h.count > 1 { format!("{} 외 {}개", h.first, h.count - 1) } else { h.first.clone() };
    let line = |at, text: &str, size, color| p.text(at, Align2::CENTER_CENTER, text, FontId::proportional(size), color);
    if let Err(why) = can {
        line(screen.center(), why, 15.0, TEXT);
        return;
    }
    let inner = screen.shrink(20.0);
    let half = vec2((inner.width() - 16.0) / 2.0, inner.height());
    for (n, (place, title)) in PLACES.into_iter().enumerate() {
        let rect = Rect::from_min_size(inner.min + vec2(n as f32 * (half.x + 16.0), 0.0), half);
        let on = place == h.place;
        p.rect_filled(rect, CornerRadius::same(14), BACK.gamma_multiply(0.88));
        p.rect(rect, CornerRadius::same(14), if on { BLUE.gamma_multiply(0.4) } else { Color32::TRANSPARENT }, Stroke::new(if on { 2.0 } else { 1.0 }, if on { BLUE } else { EDGE }), StrokeKind::Inside);
        icon(&p, rect.center() - vec2(0.0, 44.0), place, if on { Color32::WHITE } else { DIM });
        line(rect.center() + vec2(0.0, 6.0), title, 19.0, if on { Color32::WHITE } else { TEXT });
        line(rect.center() + vec2(0.0, 32.0), if on { "여기에 놓으면 보내요" } else { "" }, 13.0, TEXT);
    }
    let galley = p.layout_no_wrap(format!("{what} → {to}"), FontId::proportional(13.0), TEXT);
    let pill = Rect::from_center_size(egui::pos2(inner.center().x, inner.top() + 26.0), galley.size().min(vec2(inner.width() - 60.0, 40.0)) + vec2(28.0, 14.0));
    p.rect(pill, CornerRadius::same(8), BACK, Stroke::new(1.0, LINE), StrokeKind::Inside);
    p.with_clip_rect(pill.shrink2(vec2(14.0, 0.0))).galley(pill.min + vec2(14.0, 7.0), galley, TEXT);
}

/// 받는 상자로 내려오는 화살표, 또는 모니터
fn icon(p: &egui::Painter, c: egui::Pos2, place: Place, color: Color32) {
    let line = Stroke::new(2.5, color);
    let at = |x: f32, y: f32| c + vec2(x, y);
    match place {
        Place::Downloads => {
            p.line_segment([at(0.0, -16.0), at(0.0, 6.0)], line);
            p.line(vec![at(-8.0, -2.0), at(0.0, 6.0), at(8.0, -2.0)], line);
            p.line(vec![at(-16.0, 6.0), at(-16.0, 15.0), at(16.0, 15.0), at(16.0, 6.0)], line);
        }
        Place::Desktop => {
            p.rect_stroke(Rect::from_center_size(at(0.0, -3.0), vec2(38.0, 25.0)), CornerRadius::same(3), line, StrokeKind::Middle);
            p.line_segment([at(0.0, 10.0), at(0.0, 16.0)], line);
            p.line_segment([at(-9.0, 16.0), at(9.0, 16.0)], line);
        }
    }
}

/// 보내는 것 하나. [치우기]를 눌렀으면 참
fn row(ui: &mut Ui, job: &Job) -> bool {
    let mut dismissed = false;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let moving = matches!(job.state, State::Moving { .. });
            let (rect, r) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            let r = r.on_hover_text(if moving { "그만 보내기" } else { "닫기" });
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, if moving { "그만 보내기" } else { "닫기" }));
            let line = Stroke::new(1.5, if r.hovered() { TEXT } else { DIM });
            for flip in [1.0, -1.0] {
                ui.painter().line_segment([rect.center() + vec2(-4.0, -4.0 * flip), rect.center() + vec2(4.0, 4.0 * flip)], line);
            }
            dismissed = r.clicked();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(&job.label).strong()).truncate()));
        });
    });
    match &job.state {
        State::Moving { done, total, speed } => {
            let part = if *total == 0 { 0.0 } else { (*done as f64 / *total as f64) as f32 };
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0), Sense::hover());
            ui.painter().rect_filled(rect, 2.5, LINE);
            ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width() * part, rect.height())), 2.5, BLUE);
            ui.add_space(2.0);
            ui.label(RichText::new(detail(*done, *total, speed.rate, job.place)).color(DIM));
        }
        State::Ended { text, ok, .. } => {
            ui.label(RichText::new(text).color(if *ok { GREEN } else { RED }));
        }
    }
    dismissed
}

/// `다운로드로 보내는 중 · 45% · 12.3MB/s · 1분 남음`
fn detail(done: u64, total: u64, rate: Option<f64>, place: Place) -> String {
    if total == 0 {
        return "보낼 준비를 하고 있어요".into();
    }
    if done >= total {
        return "마무리하고 있어요".into();
    }
    let mut out = format!("{} · {}%", place_name(place), done * 100 / total);
    if let Some(rate) = rate.filter(|r| *r > 1.0) {
        out += &format!(" · {}/s", size(rate));
        let left = ((total - done) as f64 / rate).ceil() as u64;
        out += &match left {
            0..=59 => format!(" · {left}초 남음"),
            60..=3599 => format!(" · {}분 남음", left.div_ceil(60)),
            _ => format!(" · {}시간 {}분 남음", left / 3600, left % 3600 / 60),
        };
    }
    out
}

fn size(bytes: f64) -> String {
    match bytes {
        b if b >= 1e9 => format!("{:.1}GB", b / 1e9),
        b if b >= 1e6 => format!("{:.1}MB", b / 1e6),
        b => format!("{:.0}KB", (b / 1e3).max(1.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_detail_line_reads_well() {
        assert_eq!(detail(0, 0, None, Place::Downloads), "보낼 준비를 하고 있어요");
        assert_eq!(detail(45, 100, None, Place::Desktop), "바탕 화면 · 45%");
        assert_eq!(detail(500_000_000, 1_000_000_000, Some(12_300_000.0), Place::Downloads), "다운로드 · 50% · 12.3MB/s · 41초 남음");
        assert_eq!(detail(1, 1_000_000_000, Some(1_000_000.0), Place::Downloads), "다운로드 · 0% · 1.0MB/s · 17분 남음");
        assert_eq!(detail(1, 9_000_000_000, Some(1_000_000.0), Place::Downloads), "다운로드 · 0% · 1.0MB/s · 2시간 30분 남음");
        assert_eq!(detail(7, 7, Some(1.0), Place::Downloads), "마무리하고 있어요");
    }
}
