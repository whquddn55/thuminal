//! 상대 컴퓨터의 모니터 배치: 그림에서 끌어 옮기고, 가상 모니터를 더하고 지운다.

use egui::{Align2, Color32, CursorIcon, FontId, Frame, Popup, PopupCloseBehavior, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use thuminal_screen_core::{Monitor, Spot};

use super::bar::{Action, BLUE, DIM, EDGE, LINE, RED, TEXT};

/// 배치 그림의 크기
const CANVAS: Vec2 = vec2(340.0, 190.0);
/// 그림에서 이만큼 가까우면 이웃 모니터의 끝에 나란히 맞춘다
const MAGNET: f32 = 7.0;

/// 가상 모니터의 크기 (화소)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    /// 배율 2. 글자가 두 배로 촘촘하다
    pub retina: bool,
}

impl Size {
    pub fn scale(self) -> f32 {
        if self.retina { 2.0 } else { 1.0 }
    }

    fn of(m: &Monitor) -> Self {
        Self { width: m.width, height: m.height, retina: m.scale >= 1.5 }
    }

    fn label(self) -> String {
        format!("{}×{}{}", self.width, self.height, if self.retina { " (Retina)" } else { "" })
    }
}

const SIZES: [Size; 3] = [
    Size { width: 1920, height: 1080, retina: false },
    Size { width: 2560, height: 1440, retina: false },
    Size { width: 3840, height: 2160, retina: true },
];

/// 모니터들이 놓인 자리. [`Monitor`] 의 `x` · `y` 와 같은 단위다
fn rects(monitors: &[Monitor]) -> Vec<Rect> {
    // 자리에는 가장 큰 배율이 곱해져 있다. 크기도 그만큼 키워야 맞닿는다
    let unit = monitors.iter().map(|m| m.scale).fold(1.0, f32::max);
    monitors.iter().map(|m| Rect::from_min_size(pos2(m.x as f32, m.y as f32), vec2(m.width as f32, m.height as f32) * (unit / m.scale.max(0.1)))).collect()
}

/// 변을 맞대고 있다. 모서리만 닿은 것은 포인터가 넘어가지 못한다
fn touches(a: Rect, b: Rect) -> bool {
    let (x, y) = (a.right().min(b.right()) - a.left().max(b.left()), a.bottom().min(b.bottom()) - a.top().max(b.top()));
    (x.abs() < 2.0 && y > 2.0) || (y.abs() < 2.0 && x > 2.0)
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.shrink(1.0).intersects(b.shrink(1.0))
}

/// `r` 에서 가장 가까운, 다른 모니터와 변을 맞대고 아무것도 가리지 않는 자리
fn dock(r: Rect, others: &[Rect], magnet: f32) -> Rect {
    let size = r.size();
    // 변을 따라 움직일 수 있는 자리. 이웃의 끝과 가까우면 나란히 맞추고, 사이에 낀 것이 있으면 그 옆도 본다
    let slide = |want: f32, mine: f32, from: f32, to: f32, edges: &[(f32, f32)]| {
        let share = mine.min(to - from) * 0.1;
        let want = want.clamp(from - mine + share, to - share);
        let even = [from, to - mine].into_iter().find(|at| (at - want).abs() <= magnet);
        let beside = edges.iter().flat_map(move |(a, b)| [a - mine, *b]).filter(move |at| *at > from - mine + share && *at < to - share);
        std::iter::once(even.unwrap_or(want)).chain(beside).collect::<Vec<_>>()
    };
    let wide: Vec<_> = others.iter().map(|o| (o.left(), o.right())).collect();
    let tall: Vec<_> = others.iter().map(|o| (o.top(), o.bottom())).collect();
    let mut spots = Vec::new();
    for o in others {
        for y in slide(r.top(), size.y, o.top(), o.bottom(), &tall) {
            spots.extend([pos2(o.left() - size.x, y), pos2(o.right(), y)]);
        }
        for x in slide(r.left(), size.x, o.left(), o.right(), &wide) {
            spots.extend([pos2(x, o.top() - size.y), pos2(x, o.bottom())]);
        }
    }
    let free = spots.into_iter().map(|p| Rect::from_min_size(p, size)).filter(|c| !others.iter().any(|o| overlaps(*c, *o)));
    free.min_by(|a, b| a.min.distance(r.min).total_cmp(&b.min.distance(r.min))).unwrap_or(r)
}

/// `moved` 번째를 `to` 에 놓는다. 그것이 빠져 떨어진 모니터들은 주 모니터 쪽으로 붙인다
fn drop_at(all: &[Rect], primary: usize, moved: usize, to: Pos2, magnet: f32) -> Vec<Rect> {
    let mut out = all.to_vec();
    let mut left: Vec<usize> = (0..all.len()).filter(|i| *i != moved).collect();
    let Some(first) = left.iter().position(|i| *i == primary).or((!left.is_empty()).then_some(0)) else { return out };
    let mut placed = vec![out[left.remove(first)]];
    while !left.is_empty() {
        let near = |i: &usize| placed.iter().map(|p| if touches(*p, out[*i]) { -1.0 } else { p.distance_sq_to_pos(out[*i].center()) }).fold(f32::MAX, f32::min);
        let n = (0..left.len()).min_by(|a, b| near(&left[*a]).total_cmp(&near(&left[*b]))).unwrap_or(0);
        let i = left.remove(n);
        if !placed.iter().any(|p| touches(*p, out[i])) || placed.iter().any(|p| overlaps(*p, out[i])) {
            out[i] = dock(out[i], &placed, 0.0);
        }
        placed.push(out[i]);
    }
    out[moved] = dock(Rect::from_min_size(to, all[moved].size()), &placed, magnet);
    out
}

/// 배치 화면에 드는 것
pub struct Rig<'a> {
    pub monitors: &'a [Monitor],
    /// 이 창이 보는 모니터
    pub here: Option<u32>,
    /// 더하면 이 크기로 (비어 있는 내 모니터)
    pub spare: Size,
    /// 가상 모니터마다, 그것을 보는 내 모니터의 크기
    pub mine: &'a [(u32, Size)],
    /// 바꿔 달라고 하고 기다리는 중이다
    pub busy: bool,
}

#[derive(Clone, Copy, Default)]
struct Held {
    chosen: Option<u32>,
    /// 끌고 있는 모니터와 그림 위에서 움직인 거리
    drag: Option<(u32, Vec2)>,
}

pub fn button_label(monitors: &[Monitor]) -> &'static str {
    if monitors.len() > 1 { "모니터 배치" } else { "모니터 추가" }
}

pub fn button(ui: &mut Ui, s: &Rig<'_>, actions: &mut Vec<Action>) {
    let r = ui.button(button_label(s.monitors));
    let frame = Frame::popup(ui.style()).inner_margin(12);
    Popup::menu(&r).close_behavior(PopupCloseBehavior::CloseOnClickOutside).frame(frame).show(|ui| {
        // 창이 낮으면 넘치는 것은 굴려서 본다
        let room = (ui.ctx().content_rect().height() - r.rect.bottom() - 40.0).max(120.0);
        ui.set_max_height(room);
        egui::ScrollArea::vertical().max_height(room).show(ui, |ui| popup(ui, s, actions));
    });
}

fn popup(ui: &mut Ui, s: &Rig<'_>, actions: &mut Vec<Action>) {
    ui.set_width(CANVAS.x);
    // 메뉴는 단추의 여백을 없앤다
    ui.spacing_mut().button_padding = vec2(9.0, 4.0);
    ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, EDGE);
    ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0, DIM);
    let id = egui::Id::unique("monitor-layout");
    let mut held: Held = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    held.chosen = held.chosen.filter(|c| s.monitors.iter().any(|m| m.id == *c)).or(s.here);

    let several = s.monitors.len() > 1;
    let extras = s.monitors.iter().filter(|m| m.extra).count();
    let hint = match (several, extras > 0) {
        (false, _) => "그 컴퓨터에 가상 모니터를 더해요",
        (true, false) => "끌어서 옮겨요",
        (true, true) => "끌어서 옮겨요. 점선은 가상 모니터예요",
    };
    ui.label(RichText::new(hint).color(DIM));
    picture(ui, s, &mut held, actions);

    if let Some((i, m)) = s.monitors.iter().enumerate().find(|(_, m)| Some(m.id) == held.chosen) {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("모니터 {}", i + 1)).strong());
            ui.add(egui::Label::new(&m.name).truncate());
        });
        if !m.extra {
            let more = if m.primary { " · 주 모니터" } else { "" };
            ui.label(RichText::new(format!("{}{more}", Size::of(m).label())).color(DIM));
        }
        if m.extra {
            ui.add_enabled_ui(!s.busy, |ui| sizes(ui, s, m, actions));
        }
    }
    ui.separator();
    ui.horizontal(|ui| {
        let add = egui::Button::new(RichText::new("모니터 추가").color(Color32::WHITE)).fill(BLUE);
        if ui.add_enabled(!s.busy, add).clicked() {
            actions.push(Action::AddMonitor(s.spare));
        }
        if s.busy {
            ui.add(egui::Spinner::new().size(14.0).color(DIM));
            ui.label(RichText::new("바꾸는 중이에요").color(DIM));
        } else {
            ui.label(RichText::new(s.spare.label()).color(DIM));
        }
    });
    if extras > 0 {
        ui.label(RichText::new("가상 모니터는 연결을 끊어도 남아요. 다 쓰면 지워 주세요").color(DIM).size(12.0));
    }
    ui.data_mut(|d| d.insert_temp(id, held));
}

/// 고른 가상 모니터의 크기와 지우기
fn sizes(ui: &mut Ui, s: &Rig<'_>, m: &Monitor, actions: &mut Vec<Action>) {
    let now = Size::of(m);
    let mine = s.mine.iter().find(|(id, _)| *id == m.id).map(|(_, size)| *size);
    let fit = mine.map(|size| (size, format!("내 모니터에 맞춤 · {}", size.label())));
    let rest = SIZES.into_iter().filter(|size| Some(*size) != mine).map(|size| (size, size.label()));
    for (size, label) in fit.into_iter().chain(rest) {
        if ui.radio(now == size, label).clicked() && now != size {
            actions.push(Action::ResizeMonitor(m.id, size));
        }
    }
    // 메뉴의 단추는 줄을 다 차지한다. 옆으로 놓는 칸에 넣으면 글만큼만 쓴다
    let remove = ui.horizontal(|ui| ui.button(RichText::new("이 모니터 지우기").color(RED))).inner.on_hover_text("그 위에 있던 창은 남은 모니터로 옮겨져요");
    if remove.clicked() {
        actions.push(Action::RemoveMonitor(m.id));
    }
}

fn picture(ui: &mut Ui, s: &Rig<'_>, held: &mut Held, actions: &mut Vec<Action>) {
    let (canvas, _) = ui.allocate_exact_size(CANVAS, Sense::hover());
    let p = ui.painter().with_clip_rect(canvas);
    p.rect_filled(canvas, 8.0, Color32::from_rgb(0x12, 0x13, 0x16));
    let all = rects(s.monitors);
    let Some(whole) = all.iter().copied().reduce(|a, b| a.union(b)) else { return };
    // 바깥으로도 끌 자리를 남긴다
    let scale = (CANVAS.x * 0.72 / whole.width()).min(CANVAS.y * 0.72 / whole.height());
    let on_canvas = |r: Rect| Rect::from_center_size(canvas.center() + (r.center() - whole.center()) * scale, r.size() * scale);
    let primary = s.monitors.iter().position(|m| m.primary).unwrap_or(0);

    // 끌고 있는 것을 맨 위에 그린다
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|i| held.drag.is_some_and(|(id, _)| id == s.monitors[*i].id));
    for i in order {
        let m = &s.monitors[i];
        let spot = on_canvas(all[i]);
        let can_drag = all.len() > 1 && !s.busy;
        let r = ui.interact(spot, ui.id().with(("monitor", m.id)), if can_drag { Sense::click_and_drag() } else { Sense::click() });
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, held.chosen == Some(m.id), format!("모니터 {}", i + 1)));
        if r.clicked() || r.drag_started() {
            held.chosen = Some(m.id);
        }
        let mut at = spot;
        if r.dragged() || r.drag_stopped() {
            let moved = held.drag.filter(|(id, _)| *id == m.id).map_or(Vec2::ZERO, |(_, d)| d) + r.drag_delta();
            held.drag = Some((m.id, moved));
            let after = drop_at(&all, primary, i, all[i].min + moved / scale, MAGNET / scale);
            at = spot.translate(moved);
            // 놓일 자리
            p.rect(on_canvas(after[i]).shrink(1.0), 4.0, BLUE.gamma_multiply(0.25), Stroke::new(1.5, BLUE), StrokeKind::Inside);
            if r.drag_stopped() {
                held.drag = None;
                let spots: Vec<Spot> = s.monitors.iter().zip(&after).map(|(m, r)| Spot { monitor: m.id, x: r.left().round() as i32, y: r.top().round() as i32 }).collect();
                if spots.iter().zip(s.monitors).any(|(s, m)| (s.x - m.x).abs() > 1 || (s.y - m.y).abs() > 1) {
                    actions.push(Action::Arrange(spots));
                }
            }
        }
        if can_drag {
            r.on_hover_cursor(if held.drag.is_some() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        // 끄는 것은 비쳐 보여야 놓일 자리가 가려지지 않는다
        let clear = if at == spot { 1.0 } else { 0.6 };
        tile(&{
            let mut p = p.clone();
            p.set_opacity(clear);
            p
        }, at.shrink(1.0), i + 1, m, held.chosen == Some(m.id));
    }
}

fn tile(p: &egui::Painter, r: Rect, number: usize, m: &Monitor, chosen: bool) {
    let fill = if chosen { Color32::from_rgb(0x24, 0x3b, 0x63) } else { LINE };
    let edge = Stroke::new(1.5, if chosen { BLUE } else { EDGE });
    p.rect_filled(r, 4.0, fill);
    if m.extra {
        let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        p.extend(Shape::dashed_line(&corners, edge, 5.0, 4.0));
    } else {
        p.rect_stroke(r, 4.0, edge, StrokeKind::Inside);
    }
    if m.primary {
        // 맥처럼 위에 메뉴 막대를 그린다
        p.rect_filled(Rect::from_min_size(r.min + vec2(3.0, 3.0), vec2(r.width() - 6.0, 3.0)), 1.0, DIM);
    }
    let size = (r.height() * 0.3).clamp(11.0, 20.0);
    p.text(r.center(), Align2::CENTER_CENTER, number.to_string(), FontId::proportional(size), TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn sound(all: &[Rect]) {
        for (i, a) in all.iter().enumerate() {
            assert!(all.len() < 2 || all.iter().enumerate().any(|(n, b)| n != i && touches(*a, *b)), "떨어졌다: {all:?}");
            assert!(!all[i + 1..].iter().any(|b| overlaps(*a, *b)), "겹쳤다: {all:?}");
        }
    }

    #[test]
    fn drops_next_to_the_nearest_side() {
        let all = [at(0.0, 0.0, 1000.0, 600.0), at(1000.0, 0.0, 800.0, 600.0)];
        // 오른쪽에 조금 띄워 놓으면 붙고, 위가 거의 나란하면 맞춘다
        assert_eq!(drop_at(&all, 0, 1, pos2(1100.0, 15.0), 20.0)[1].min, pos2(1000.0, 0.0));
        assert_eq!(drop_at(&all, 0, 1, pos2(1100.0, 200.0), 20.0)[1].min, pos2(1000.0, 200.0));
        assert_eq!(drop_at(&all, 0, 1, pos2(-900.0, 5.0), 20.0)[1].min, pos2(-800.0, 0.0));
        assert_eq!(drop_at(&all, 0, 1, pos2(100.0, -700.0), 20.0)[1].min, pos2(100.0, -600.0));
        // 위에 얹어도 겹치지 않는다
        sound(&drop_at(&all, 0, 1, pos2(150.0, 20.0), 20.0));
        // 멀리 대각선에 놓아도 포인터가 넘어갈 만큼은 맞닿는다
        sound(&drop_at(&all, 0, 1, pos2(5000.0, 5000.0), 20.0));
    }

    #[test]
    fn taking_out_the_middle_closes_the_gap() {
        let all = [at(0.0, 0.0, 1000.0, 600.0), at(1000.0, 0.0, 800.0, 600.0), at(1800.0, 0.0, 500.0, 600.0)];
        let after = drop_at(&all, 0, 1, pos2(2400.0, 0.0), 20.0);
        assert_eq!(after.iter().map(|r| r.left()).collect::<Vec<_>>(), [0.0, 1500.0, 1000.0]);
        sound(&after);
        // 어디에 놓아도 겹치거나 떨어지지 않는다
        for x in (-2000..4000).step_by(170) {
            for y in (-1500..1500).step_by(130) {
                for moved in 0..3 {
                    sound(&drop_at(&all, 0, moved, pos2(x as f32, y as f32), 20.0));
                }
            }
        }
    }

    #[test]
    fn mixed_scales_still_touch() {
        let m = |id, x, width, height, scale| Monitor { id, name: String::new(), x, y: 0, width, height, scale, refresh: 60.0, primary: id == 1, extra: id != 1 };
        // 배율 2 인 1512pt 모니터 오른쪽에 배율 1 인 모니터. 자리는 둘 다 2 를 곱한 값이다
        let all = rects(&[m(1, 0, 3024, 1964, 2.0), m(2, 3024, 1920, 1080, 1.0)]);
        assert_eq!(all[1], at(3024.0, 0.0, 3840.0, 2160.0));
        sound(&all);
    }
}
