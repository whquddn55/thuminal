//! 창 위 막대와 가운데 안내. 그리기만 하고, 누른 것은 [`Action`] 으로 돌려준다.

use egui::{Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, vec2};
use thuminal_screen_core::Monitor;

/// 창 모드에서 막대 높이 (논리 픽셀)
pub const HEIGHT: f32 = 38.0;

const BACK: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x21);
const RAISED: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x33);
const LINE: Color32 = Color32::from_rgb(0x33, 0x36, 0x3d);
const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe8, 0xeb);
const DIM: Color32 = Color32::from_rgb(0x9a, 0xa0, 0xaa);
const BLUE: Color32 = Color32::from_rgb(0x3b, 0x82, 0xf6);
const GREEN: Color32 = Color32::from_rgb(0x34, 0xc7, 0x7b);
const AMBER: Color32 = Color32::from_rgb(0xe5, 0xa5, 0x3b);
const RED: Color32 = Color32::from_rgb(0xf0, 0x6a, 0x6a);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Auto,
    Medium,
    Low,
}

impl Quality {
    /// 와이어의 최대 비트레이트. 0 이면 길에 맞춰 알아서 한다
    pub fn max_bitrate(self) -> u32 {
        match self {
            Quality::Auto => 0,
            Quality::Medium => 8_000_000,
            Quality::Low => 3_000_000,
        }
    }
}

/// 창들이 함께 쓰는 설정
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    pub quality: Quality,
    /// 시스템 단축키(Alt+Tab · Super 등)도 상대에게 보낸다
    pub system_keys: bool,
    /// ⌘ 와 Ctrl 을 맞바꾼다
    pub swap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Live,
    Retrying(String),
    Stopped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Show(u32),
    OpenAll,
    Fullscreen,
    Prefs(Prefs),
    Retry,
    Quit,
}

/// 한 번 그리는 데 필요한 것
pub struct Scene<'a> {
    pub name: &'a str,
    pub status: &'a Status,
    pub monitors: &'a [Monitor],
    /// 이 창이 보는 모니터
    pub monitor: Option<u32>,
    /// 다른 창에 이미 떠 있는 모니터
    pub elsewhere: &'a [u32],
    pub prefs: Prefs,
    pub fullscreen: bool,
    /// 전체 화면에서 막대를 내려 둔다
    pub bar: bool,
    /// 한쪽만 맥이다
    pub mixed: bool,
    pub latency_ms: Option<u32>,
    /// 상대가 한동안 답이 없다. 곧 돌아올 수도 있어 화면은 그대로 둔다
    pub quiet: bool,
    /// 이 모니터만 안 나오는 까닭
    pub message: Option<&'a str>,
    pub has_picture: bool,
}

/// 그린 결과: 막대가 차지한 자리와 누른 것
pub struct Drawn {
    pub bar: Option<Rect>,
    pub actions: Vec<Action>,
}

pub fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(6.0, 6.0);
        s.spacing.button_padding = vec2(9.0, 4.0);
        s.spacing.interact_size.y = 26.0;
        s.interaction.selectable_labels = false;
        for font in s.text_styles.values_mut() {
            font.size = 13.0;
        }
        let v = &mut s.visuals;
        v.panel_fill = BACK;
        v.window_fill = BACK;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        let w = &mut v.widgets;
        for (state, fill) in [(&mut w.inactive, Color32::TRANSPARENT), (&mut w.hovered, RAISED), (&mut w.active, LINE), (&mut w.open, RAISED)] {
            state.bg_fill = if fill == Color32::TRANSPARENT { RAISED } else { fill };
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, TEXT);
            state.corner_radius = CornerRadius::same(6);
            state.expansion = 0.0;
        }
        w.inactive.bg_stroke = Stroke::NONE;
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    });
}

pub fn draw(ui: &mut Ui, s: &Scene<'_>) -> Drawn {
    let mut actions = Vec::new();
    let screen = ui.max_rect();
    center(ui, screen, s, &mut actions);
    let bar = if s.fullscreen {
        s.bar.then(|| {
            let area = egui::Area::new(egui::Id::unique("bar")).anchor(Align2::CENTER_TOP, vec2(0.0, 0.0)).order(egui::Order::Middle);
            let corners = CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 };
            let frame = Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(corners).inner_margin(Margin::symmetric(12, 6));
            area.show(ui.ctx(), |ui| {
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        left(ui, s, &mut actions);
                        ui.add_space(16.0);
                        right(ui, s, &mut actions);
                    })
                })
            })
            .response
            .rect
        })
    } else {
        let rect = Rect::from_min_size(screen.min, vec2(screen.width(), HEIGHT));
        ui.painter().rect_filled(rect, 0.0, BACK);
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, LINE));
        let inner = rect.shrink2(vec2(12.0, 0.0));
        // 오른쪽 단추 자리를 먼저 잡고, 남는 자리에 이름을 자른다
        let used = ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::right_to_left(Align::Center)), |ui| right(ui, s, &mut actions));
        let room = Rect::from_min_max(inner.min, Pos2::new(used.response.rect.left() - 12.0, inner.max.y));
        ui.scope_builder(UiBuilder::new().max_rect(room).layout(Layout::left_to_right(Align::Center)), |ui| left(ui, s, &mut actions));
        Some(rect)
    };
    Drawn { bar, actions }
}

/// 상태 점 · 이름 · 모니터 고르기
fn left(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let (dot, hint) = match s.status {
        Status::Live if s.quiet => (AMBER, "그 컴퓨터가 응답하지 않아요"),
        Status::Live => (GREEN, "연결됨"),
        Status::Connecting | Status::Retrying(_) => (AMBER, "연결 중"),
        Status::Stopped(_) => (RED, "연결 끊김"),
    };
    let (spot, r) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(spot.center(), 4.0, dot);
    r.on_hover_text(hint);
    let several = s.monitors.len() > 1;
    // 이름이 길어도 모니터 단추는 남긴다
    let keep = if several { 60.0 + 30.0 * s.monitors.len() as f32 + 80.0 } else { 0.0 };
    ui.scope(|ui| {
        ui.set_max_width((ui.available_width() - keep).max(40.0));
        ui.add(egui::Label::new(RichText::new(s.name).strong()).truncate());
    });
    if !several {
        return;
    }
    ui.add_space(8.0);
    ui.label(RichText::new("모니터").color(DIM));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, m) in s.monitors.iter().enumerate() {
            let here = s.monitor == Some(m.id);
            let away = s.elsewhere.contains(&m.id);
            let mut hint = format!("{} · {}×{}", m.name, m.width, m.height);
            if m.primary {
                hint += " · 주 모니터";
            }
            if away {
                hint += "\n다른 창에 열려 있어요. 누르면 그 창으로 가요";
            }
            let r = ui.selectable_label(here, RichText::new(format!("{}", i + 1)).color(if here { Color32::WHITE } else { TEXT }));
            if away {
                ui.painter().circle_filled(r.rect.center_bottom() - vec2(0.0, 3.0), 1.5, BLUE);
            }
            if r.on_hover_text(hint).clicked() && !here {
                actions.push(Action::Show(m.id));
            }
        }
    });
    let missing = s.monitors.len() - s.elsewhere.len() - usize::from(s.monitor.is_some());
    if missing > 0 && ui.button("모두 열기").on_hover_text("모니터마다 창을 하나씩 열어요").clicked() {
        actions.push(Action::OpenAll);
    }
}

/// 지연 · 설정 · 전체 화면 · 끊기. 오른쪽부터 놓는다 (전체 화면 막대에서는 왼쪽부터라 차례가 뒤집힌다)
fn right(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let mut parts: [&mut dyn FnMut(&mut Ui, &mut Vec<Action>); 4] = [
        &mut |ui, actions| {
            if ui.button(RichText::new("연결 끊기").color(RED)).clicked() {
                actions.push(Action::Quit);
            }
        },
        &mut |ui, actions| {
            let label = if s.fullscreen { "창으로" } else { "전체 화면" };
            let keys = if cfg!(target_os = "macos") { "⌃⌥⇧F" } else { "Ctrl+Alt+Shift+F" };
            if ui.button(label).on_hover_text(keys).clicked() {
                actions.push(Action::Fullscreen);
            }
        },
        &mut |ui, actions| {
            ui.menu_button("설정", |ui| settings(ui, s, actions));
        },
        &mut |ui, _| {
            if s.quiet {
                ui.label(RichText::new("응답 없음").color(AMBER)).on_hover_text("돌아오면 이어서 보여요. 돌아오지 않으면 다시 연결해요");
            } else if let (Status::Live, Some(ms)) = (s.status, s.latency_ms) {
                let color = if ms > 120 { AMBER } else { DIM };
                ui.label(RichText::new(format!("{ms}ms")).color(color)).on_hover_text("그 컴퓨터 화면이 여기 보이기까지 걸린 시간");
            }
        },
    ];
    if s.fullscreen {
        parts.reverse();
    }
    for p in parts {
        p(ui, actions);
    }
}

fn settings(ui: &mut Ui, s: &Scene<'_>, actions: &mut Vec<Action>) {
    ui.set_min_width(210.0);
    let mut prefs = s.prefs;
    ui.label(RichText::new("화질").color(DIM));
    for (q, label) in [(Quality::Auto, "자동"), (Quality::Medium, "보통 (최대 8Mbps)"), (Quality::Low, "데이터 절약 (최대 3Mbps)")] {
        ui.radio_value(&mut prefs.quality, q, label);
    }
    ui.separator();
    ui.label(RichText::new("키보드").color(DIM));
    // 맥 · Windows 는 아직 시스템 단축키를 잡지 못한다
    if cfg!(target_os = "linux") {
        ui.checkbox(&mut prefs.system_keys, "Alt+Tab 같은 단축키도 보내기");
    }
    if s.mixed {
        ui.checkbox(&mut prefs.swap, "Ctrl과 ⌘ 바꾸기");
    }
    if !s.mixed && !cfg!(target_os = "linux") {
        ui.label("바꿀 것이 없어요");
    }
    if prefs != s.prefs {
        actions.push(Action::Prefs(prefs));
    }
}

/// 그림이 없거나 멈췄을 때 가운데에 까닭을 보인다
fn center(ui: &mut Ui, screen: Rect, s: &Scene<'_>, actions: &mut Vec<Action>) {
    let (title, detail, spin) = match (s.status, s.message) {
        (Status::Connecting, _) => (format!("{}에 연결하는 중이에요", s.name), None, true),
        // 모니터 목록이 없으면 아직 한 번도 연결되지 않은 것이다
        (Status::Retrying(why), _) if s.monitors.is_empty() => (format!("{}에 연결하는 중이에요", s.name), Some(why.as_str()), true),
        (Status::Retrying(why), _) => ("다시 연결하는 중이에요".to_string(), Some(why.as_str()), true),
        (Status::Stopped(why), _) => (why.clone(), None, false),
        (Status::Live, Some(why)) => ("이 모니터를 볼 수 없어요".to_string(), Some(why), false),
        (Status::Live, None) if !s.has_picture => ("화면을 받는 중이에요".to_string(), None, true),
        (Status::Live, None) => return,
    };
    // 멈춘 그림 위에서도 글이 읽히게 어둡게 덮는다
    if s.has_picture {
        ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(150));
    }
    let width = 360f32.min(screen.width() - 32.0).max(120.0);
    egui::Area::new(egui::Id::unique("notice")).anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0)).order(egui::Order::Middle).show(ui.ctx(), |ui| {
        Frame::new().fill(BACK).stroke(Stroke::new(1.0, LINE)).corner_radius(12).inner_margin(Margin::symmetric(24, 20)).show(ui, |ui| {
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if spin {
                    ui.add(egui::Spinner::new().size(20.0).color(DIM));
                }
                ui.label(RichText::new(title).size(15.0).strong());
                if let Some(detail) = detail {
                    ui.label(RichText::new(detail).color(DIM));
                }
                if !matches!(s.status, Status::Stopped(_)) {
                    return;
                }
                ui.add_space(4.0);
                let size = vec2(96.0, 30.0);
                let (row, _) = ui.allocate_exact_size(vec2(size.x * 2.0 + 8.0, size.y), Sense::hover());
                let retry = egui::Button::new(RichText::new("다시 연결").color(Color32::WHITE)).fill(BLUE);
                if ui.put(Rect::from_min_size(row.min, size), retry).clicked() {
                    actions.push(Action::Retry);
                }
                let close = Rect::from_min_size(row.min + vec2(size.x + 8.0, 0.0), size);
                ui.painter().rect_stroke(close, 6.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
                if ui.put(close, egui::Button::new("닫기")).clicked() {
                    actions.push(Action::Quit);
                }
            });
        });
    });
}
