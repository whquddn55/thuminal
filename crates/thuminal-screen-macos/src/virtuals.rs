//! 꽂지 않은 모니터를 만들어 더하기 (`CGVirtualDisplay`).
//!
//! 애플이 문서에 적지 않은 클래스라 실행할 때 찾고, 없으면 기능이 없는 것으로 본다 (BetterDisplay 같은 앱이 쓰는 것과 같다).
//! 모니터는 만든 프로세스의 것이라 도우미가 죽으면 macOS 가 빼고, 그 위의 창은 남은 모니터로 옮긴다.
//!
//! 여럿 가운데 하나를 뺀 뒤 새로 더하면, macOS 는 새 모니터를 잡을 때 **다른 가상 모니터의 그림**을 준다 (15 · 26 에서 확인,
//! FB17797423). 모두 빼고 다시 만들면 맞는다. 그래서 한 번 뺀 뒤에 더할 때는 다 다시 만든다 ([`State::holed`]).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::runtime::{AnyClass, NSObject};
use objc2::msg_send;
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{
    CGBeginDisplayConfiguration, CGCancelDisplayConfiguration, CGCompleteDisplayConfiguration, CGConfigureDisplayOrigin, CGConfigureOption, CGDirectDisplayID, CGDisplayCopyDisplayMode,
    CGDisplayModelNumber, CGDisplayVendorNumber, CGError,
};
use objc2_foundation::{NSArray, NSString};
use thuminal_screen_core::{ExtraMonitors, Result, ScreenError, Spot};
use tracing::{info, warn};

use crate::cf::Carry;
use crate::display::{Display, Mode, displays, modes, switch, unit};
use crate::menu;

/// 우리 것을 알아보는 제조사 · 모델 번호
const VENDOR: u32 = 0x7468;
const MODEL: u32 = 0x6d6e;
/// 더할 수 있는 수
const MOST: usize = 4;
/// 만들거나 뺀 것이 모니터 목록에 나타나기까지. 여럿이면 하나에 1초를 넘기도 한다
const SETTLE: Duration = Duration::from_secs(5);

/// 모니터 하나의 모양. 일련번호가 같으면 macOS 가 같은 모니터로 보아 자리와 창을 기억한다
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    serial: u32,
    width: u32,
    height: u32,
    retina: bool,
}

struct Made {
    shape: Shape,
    /// 만들 때 정한 가장 큰 크기. 이보다 키우면 배율 2 를 잃는다
    most: (u32, u32),
    id: CGDirectDisplayID,
    display: Carry<Retained<NSObject>>,
}

#[derive(Default)]
struct State {
    made: Vec<Made>,
    /// 여럿 가운데 하나를 뺐다. 더하기 전에 모두 다시 만들어야 한다
    holed: bool,
}

static STATE: Mutex<State> = Mutex::new(State { made: Vec::new(), holed: false });
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 만들고 빼는 일이 끝나기를 기다린다. 들고 있는 동안에는 바뀌지 않는다
pub fn settled() -> impl Drop {
    state()
}

pub fn is_ours(id: CGDirectDisplayID) -> bool {
    CGDisplayVendorNumber(id) == VENDOR && CGDisplayModelNumber(id) == MODEL
}

struct Classes {
    about: &'static AnyClass,
    settings: &'static AnyClass,
    mode: &'static AnyClass,
    display: &'static AnyClass,
}

/// 클래스와, 쓸 메서드가 모두 있어야 한다. 없는 메서드를 부르면 도우미가 죽는다
fn classes() -> Option<Classes> {
    let c = Classes {
        about: AnyClass::get(c"CGVirtualDisplayDescriptor")?,
        settings: AnyClass::get(c"CGVirtualDisplaySettings")?,
        mode: AnyClass::get(c"CGVirtualDisplayMode")?,
        display: AnyClass::get(c"CGVirtualDisplay")?,
    };
    use objc2::sel;
    let needs = [
        (c.about, &[sel!(setQueue:), sel!(setName:), sel!(setMaxPixelsWide:), sel!(setMaxPixelsHigh:), sel!(setSizeInMillimeters:), sel!(setVendorID:), sel!(setProductID:), sel!(setSerialNum:)][..]),
        (c.settings, &[sel!(setHiDPI:), sel!(setModes:)]),
        (c.mode, &[sel!(initWithWidth:height:refreshRate:)]),
        (c.display, &[sel!(initWithDescriptor:), sel!(applySettings:), sel!(displayID)]),
    ];
    needs.iter().all(|(class, all)| all.iter().all(|s| class.instance_method(*s).is_some())).then_some(c)
}

pub fn possible() -> bool {
    classes().is_some()
}

fn oops(message: &str) -> ScreenError {
    ScreenError::Unavailable(message.into())
}

/// 되면 `true`. 모니터가 생기고 없어지는 것은 조금 뒤에 보인다
fn wait(done: impl Fn(&[Display]) -> bool) -> bool {
    let until = Instant::now() + SETTLE;
    loop {
        if displays().is_ok_and(|all| done(&all)) {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn settings(c: &Classes, s: Shape) -> Retained<NSObject> {
    let sizes = [(s.width, s.height), (s.width / 2, s.height / 2)];
    // SAFETY: [`classes`] 가 있는지 본 메서드들이다. 서명은 디버그 빌드의 objc2 가 부를 때마다 실제 메서드와 맞는지 본다
    unsafe {
        let modes: Vec<Retained<NSObject>> = sizes[..if s.retina { 2 } else { 1 }]
            .iter()
            .filter_map(|(w, h)| {
                let empty: Allocated<NSObject> = msg_send![c.mode, alloc];
                msg_send![empty, initWithWidth: *w, height: *h, refreshRate: 60.0f64]
            })
            .collect();
        let out: Retained<NSObject> = msg_send![c.settings, new];
        let _: () = msg_send![&*out, setHiDPI: s.retina as u32];
        let _: () = msg_send![&*out, setModes: &*NSArray::from_retained_slice(&modes)];
        out
    }
}

fn make(s: Shape) -> Result<Made> {
    let c = classes().ok_or_else(|| oops("이 macOS에서는 모니터를 더할 수 없어요"))?;
    let failed = || oops("모니터를 더하지 못했어요. 크기를 줄여 다시 시도해 주세요");
    // 물리 크기로 촘촘함을 정한다. 작게 주면 macOS 가 배율 2 인 화면으로 보아 배율 1 의 크기를 반으로 줄인다
    let (points, mm) = if s.retina { (2.0, 0.2) } else { (1.0, 0.25) };
    let made = autoreleasepool(|_| {
        // SAFETY: 위 [`settings`] 와 같다
        unsafe {
            let a: Retained<NSObject> = msg_send![c.about, new];
            let _: () = msg_send![&*a, setQueue: &*dispatch2::DispatchQueue::new("dev.thuminal.screen.monitor", None)];
            let _: () = msg_send![&*a, setName: &*NSString::from_str(&format!("가상 모니터 {}", s.serial))];
            let _: () = msg_send![&*a, setMaxPixelsWide: s.width];
            let _: () = msg_send![&*a, setMaxPixelsHigh: s.height];
            let _: () = msg_send![&*a, setSizeInMillimeters: CGSize::new(f64::from(s.width) / points * mm, f64::from(s.height) / points * mm)];
            let _: () = msg_send![&*a, setVendorID: VENDOR];
            let _: () = msg_send![&*a, setProductID: MODEL];
            let _: () = msg_send![&*a, setSerialNum: s.serial];
            let empty: Allocated<NSObject> = msg_send![c.display, alloc];
            let d: Option<Retained<NSObject>> = msg_send![empty, initWithDescriptor: &*a];
            let d = d.ok_or_else(failed)?;
            let ok: bool = msg_send![&*d, applySettings: &*settings(&c, s)];
            let id: u32 = msg_send![&*d, displayID];
            if ok && id != 0 { Ok(Made { shape: s, most: (s.width, s.height), id, display: Carry(d) }) } else { Err(failed()) }
        }
    })?;
    if !wait(|all| all.iter().any(|d| d.id == made.id)) {
        warn!(event = "virtual_monitor_missing", ?s);
        return Err(failed());
    }
    dress(&made);
    Ok(made)
}

/// macOS 가 기억해 둔 다른 해상도로 켜졌으면 바라던 것으로 바꾼다
fn dress(m: &Made) {
    let (want, scale) = ((m.shape.width, m.shape.height), if m.shape.retina { 2.0 } else { 1.0 });
    let right = |x: &Mode| x.pixels == want && (x.scale() - scale).abs() < 0.1;
    if CGDisplayCopyDisplayMode(m.id).is_some_and(|now| right(&Mode::of(&now))) {
        return;
    }
    match modes(m.id).iter().find(|x| right(&Mode::of(x))) {
        Some(x) => drop(switch(m.id, x).inspect_err(|e| warn!(event = "virtual_monitor_mode", error = %e))),
        None => warn!(event = "virtual_monitor_mode", ?want, scale),
    }
}

/// 모니터를 옮긴다 (pt). 주 모니터가 원점이 되게 모두 민다. 로그인해 있는 동안 남고, macOS 가 모니터 조합마다 따로 기억한다
fn place(mut spots: Vec<(CGDirectDisplayID, f64, f64)>, main: CGDirectDisplayID) -> Result<()> {
    let (x, y) = spots.iter().find(|s| s.0 == main).map_or((0.0, 0.0), |s| (s.1, s.2));
    spots.iter_mut().for_each(|s| (s.1, s.2) = (s.1 - x, s.2 - y));
    let mut config = std::ptr::null_mut();
    // SAFETY: 받을 자리를 넘겨 설정을 시작하고, 성공했을 때만 그것으로 바꾸고 마친다(실패하면 버린다)
    let done = unsafe {
        let mut e = CGBeginDisplayConfiguration(&mut config);
        if e == CGError::Success {
            e = spots.iter().map(|(id, x, y)| CGConfigureDisplayOrigin(config, *id, x.round() as i32, y.round() as i32)).find(|e| *e != CGError::Success).unwrap_or(CGError::Success);
            if e == CGError::Success {
                e = CGCompleteDisplayConfiguration(config, CGConfigureOption::ForSession);
            } else {
                CGCancelDisplayConfiguration(config);
            }
        }
        e
    };
    if done == CGError::Success { Ok(()) } else { Err(ScreenError::Unavailable(format!("모니터를 옮기지 못했어요 ({})", done.0))) }
}

fn main_of(all: &[Display]) -> CGDirectDisplayID {
    all.iter().find(|d| d.monitor.primary).map_or(0, |d| d.id)
}

impl State {
    fn index(&self, monitor: u32) -> Result<usize> {
        let id = displays()?.iter().find(|d| d.monitor.id == monitor).map(|d| d.id);
        self.made.iter().position(|m| Some(m.id) == id).ok_or_else(|| oops("더한 모니터가 아니라서 바꿀 수 없어요"))
    }

    fn told(&self) {
        COUNT.store(self.made.len(), Ordering::Release);
        menu::show(self.made.len());
    }

    /// 뺀 것이 목록에서 사라질 때까지 기다린다
    fn take_out(&mut self, gone: Vec<Made>) {
        let ids: Vec<_> = gone.iter().map(|m| m.id).collect();
        autoreleasepool(|_| drop(gone));
        if !wait(|all| !all.iter().any(|d| ids.contains(&d.id))) {
            warn!(event = "virtual_monitor_stays", ?ids);
        }
        self.holed = !self.made.is_empty();
    }

    /// 모두 빼고 이 모양들로 다시 만든다. 자리는 되돌린다. 만들지 못한 것은 빠지고 까닭을 돌려준다
    fn rebuild(&mut self, shapes: Vec<Shape>) -> Result<()> {
        let before = displays()?;
        // macOS 가 모니터를 부르는 번호는 다시 만들면 바뀐다
        let was: Vec<(u32, f64, f64)> = before.iter().map(|d| (d.monitor.id, d.bounds.origin.x, d.bounds.origin.y)).collect();
        let gone = std::mem::take(&mut self.made);
        self.take_out(gone);
        let mut done = Ok(());
        for s in shapes {
            match make(s) {
                Ok(m) => self.made.push(m),
                Err(e) => done = Err(e),
            }
        }
        self.holed = done.is_err() && !self.made.is_empty();
        let now = displays()?;
        let spots = now.iter().filter_map(|d| was.iter().find(|w| w.0 == d.monitor.id).map(|w| (d.id, w.1, w.2))).collect();
        place(spots, main_of(&now))?;
        done
    }
}

/// 이 맥에 더한 가상 모니터들
pub struct Virtuals;

impl ExtraMonitors for Virtuals {
    fn add(&self, width: u32, height: u32, scale: f32) -> Result<u32> {
        let mut s = state();
        if s.made.len() >= MOST {
            return Err(ScreenError::Unavailable(format!("모니터는 {MOST}개까지 더할 수 있어요")));
        }
        let serial = (1..).find(|n| s.made.iter().all(|m| m.shape.serial != *n)).unwrap_or(1);
        let shape = shape(serial, width, height, scale);
        if s.holed {
            let shapes = s.made.iter().map(|m| m.shape).collect();
            let again = s.rebuild(shapes);
            s.told();
            again?;
        }
        // 만들다 만 것도 뺀 것과 같다
        let made = make(shape).inspect_err(|_| s.holed = !s.made.is_empty())?;
        let id = made.id;
        s.made.push(made);
        s.told();
        let all = displays()?;
        let right = all.iter().filter(|d| d.id != id).max_by(|a, b| (a.bounds.origin.x + a.bounds.size.width).total_cmp(&(b.bounds.origin.x + b.bounds.size.width)));
        if let Some(r) = right {
            let spots = all.iter().map(|d| if d.id == id { (id, r.bounds.origin.x + r.bounds.size.width, r.bounds.origin.y) } else { (d.id, d.bounds.origin.x, d.bounds.origin.y) });
            place(spots.collect(), main_of(&all))?;
        }
        info!(event = "virtual_monitor_added", ?shape, count = s.made.len());
        all.iter().find(|d| d.id == id).map(|d| d.monitor.id).ok_or_else(|| oops("모니터가 꺼졌거나 빠졌어요"))
    }

    fn resize(&self, monitor: u32, width: u32, height: u32, scale: f32) -> Result<()> {
        let mut s = state();
        let i = s.index(monitor)?;
        let m = &mut s.made[i];
        let want = shape(m.shape.serial, width, height, scale);
        if want == m.shape {
            return Ok(());
        }
        // 만들 때 정한 것 안에서는 끄지 않고 바뀐다
        if want.retina == m.shape.retina && want.width <= m.most.0 && want.height <= m.most.1
            && let Some(c) = classes()
        {
            let display = &m.display.0;
            // SAFETY: [`classes`] 가 있는지 본 메서드다
            let ok: bool = autoreleasepool(|_| unsafe { msg_send![&**display, applySettings: &*settings(&c, want)] });
            if ok {
                m.shape = want;
                let id = m.id;
                wait(|all| all.iter().any(|d| d.id == id));
                dress(&s.made[i]);
                return Ok(());
            }
        }
        let shapes = s.made.iter().enumerate().map(|(n, m)| if n == i { want } else { m.shape }).collect();
        let done = s.rebuild(shapes);
        s.told();
        done
    }

    fn remove(&self, monitor: Option<u32>) -> Result<()> {
        let mut s = state();
        let gone = match monitor {
            Some(m) => {
                let i = s.index(m)?;
                vec![s.made.remove(i)]
            }
            None => std::mem::take(&mut s.made),
        };
        if !gone.is_empty() {
            s.take_out(gone);
            s.told();
            info!(event = "virtual_monitor_removed", left = s.made.len());
        }
        Ok(())
    }

    fn arrange(&self, spots: &[Spot]) -> Result<()> {
        let _s = state();
        let all = displays()?;
        let unit = unit(&all);
        let at = |d: &Display| spots.iter().find(|s| s.monitor == d.monitor.id).map_or((d.bounds.origin.x, d.bounds.origin.y), |s| (f64::from(s.x) / unit, f64::from(s.y) / unit));
        place(all.iter().map(|d| (d.id, at(d).0, at(d).1)).collect(), main_of(&all))
    }

    fn count(&self) -> usize {
        COUNT.load(Ordering::Acquire)
    }
}

/// 배율은 1 과 2 만 있다. 배율 2 는 짝수여야 점으로 나눠떨어진다
fn shape(serial: u32, width: u32, height: u32, scale: f32) -> Shape {
    Shape { serial, width: width & !1, height: height & !1, retina: scale >= 1.5 }
}
