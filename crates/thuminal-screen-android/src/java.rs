//! 자바 `dev.thuminal.app.Screen` 의 native 함수들.

use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use jni::errors::ThrowRuntimeExAndDefault;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jfloat, jlong};
use jni::{Env, EnvUnowned};
use ndk::native_window::NativeWindow;

use crate::decoder::{Phone, Screen};
use crate::session::{Say, Session};

struct Open {
    session: Session,
    screen: Arc<Screen>,
}

/// 자바에는 번호만 준다. 닫은 뒤에 늦게 온 부름은 아무것도 찾지 못한다
static OPEN: LazyLock<Mutex<HashMap<i64, Arc<Open>>>> = LazyLock::new(Default::default);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn find(id: jlong) -> Option<Arc<Open>> {
    OPEN.lock().unwrap().get(&id).cloned()
}

type Done<T> = Result<T, jni::errors::Error>;

/// 연결을 시작한다. 번호를 돌려주고, 시작하지 못하면 0
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_open<'a>(mut env: EnvUnowned<'a>, _: JClass<'a>, base: JString<'a>, token: JString<'a>) -> jlong {
    env.with_env(|_| -> Done<jlong> {
        let screen = Arc::new(Screen::default());
        let Ok(session) = Session::start(base.to_string(), token.to_string(), Arc::new(Phone(screen.clone()))) else { return Ok(0) };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        OPEN.lock().unwrap().insert(id, Arc::new(Open { session, screen }));
        Ok(id)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 그릴 곳을 바꾼다. `null` 이면 그리지 않는다
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_surface<'a>(mut env: EnvUnowned<'a>, _: JClass<'a>, id: jlong, surface: JObject<'a>) {
    env.with_env(|env| -> Done<()> {
        let Some(o) = find(id) else { return Ok(()) };
        let window = (!surface.is_null()).then(|| window(env, &surface)).flatten();
        let on = window.is_some();
        o.screen.set(window);
        o.session.say(Say::Visible { on });
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

fn window(env: &Env, surface: &JObject) -> Option<NativeWindow> {
    // SAFETY: 자바가 준 살아 있는 Surface 다. 돌려받은 것은 우리 몫이라 NativeWindow 가 놓는다
    unsafe { NonNull::new(ndk_sys::ANativeWindow_fromSurface(env.get_raw().cast(), surface.as_raw().cast())).map(|p| NativeWindow::from_ptr(p)) }
}

/// [`Say`] 하나 (JSON)
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_say<'a>(mut env: EnvUnowned<'a>, _: JClass<'a>, id: jlong, json: JString<'a>) {
    env.with_env(|_| -> Done<()> {
        if let (Some(o), Ok(s)) = (find(id), serde_json::from_str(&json.to_string())) {
            o.session.say(s);
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 포인터 이동. 잦아서 JSON 을 거치지 않는다
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_move<'a>(_: EnvUnowned<'a>, _: JClass<'a>, id: jlong, x: jfloat, y: jfloat) {
    if let Some(o) = find(id) {
        o.session.say(Say::Move { x, y });
    }
}

/// 다음 소식(JSON)을 기다린다. 닫았으면 `null`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_next<'a>(mut env: EnvUnowned<'a>, _: JClass<'a>, id: jlong) -> JString<'a> {
    env.with_env(|env| -> Done<JString<'a>> {
        match find(id).and_then(|o| o.session.next()) {
            Some(t) => JString::from_str(env, serde_json::to_string(&t).unwrap_or_default()),
            None => Ok(JString::null()),
        }
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// 포인터 그림: 가로 · 세로 · 기준점 x · y (u16 넷, 큰 자리 먼저) 뒤에 RGBA
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_cursor<'a>(mut env: EnvUnowned<'a>, _: JClass<'a>, id: jlong) -> JByteArray<'a> {
    env.with_env(|env| -> Done<JByteArray<'a>> {
        let c = find(id).map(|o| o.session.cursor()).unwrap_or_default();
        let mut out: Vec<u8> = [c.width, c.height, c.hot_x, c.hot_y].iter().flat_map(|n| n.to_be_bytes()).collect();
        out.extend(c.rgba);
        env.byte_array_from_slice(&out)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_thuminal_app_Screen_close<'a>(_: EnvUnowned<'a>, _: JClass<'a>, id: jlong) {
    if let Some(o) = OPEN.lock().unwrap().remove(&id) {
        o.screen.set(None);
        o.session.stop();
    }
}
