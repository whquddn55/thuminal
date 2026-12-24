//! 다른 컴퓨터의 화면을 보는 창(원격 제어)을 연다. 컴퓨터마다 하나만 띄우고, 이미 떠 있으면 앞으로 부른다.

use std::collections::HashMap;

use tauri::State;
use thuminal_client::screen::View;
use thuminal_protocol::paths::Paths;
use tokio::sync::Mutex;

use crate::{AppState, CmdResult};

#[derive(Default)]
pub struct Views(Mutex<HashMap<String, View>>);

#[tauri::command]
pub async fn screen_open(state: State<'_, AppState>, views: State<'_, Views>, id: String) -> CmdResult<()> {
    // 창이 뜨는 동안 한 번 더 누르면 기다렸다가 그 창을 앞으로 부른다
    let mut views = views.0.lock().await;
    if views.get_mut(&id).is_some_and(View::raise) {
        return Ok(());
    }
    let (name, base, token) = {
        let remotes = state.remotes.lock().unwrap();
        let r = &remotes.get(&id).ok_or_else(|| format!("등록하지 않은 원격 컴퓨터예요: {id}"))?.record;
        (r.name.clone(), r.base.clone(), r.token.clone())
    };
    let mut view = View::open(&Paths::default_home(), &name, &base, &token).map_err(|e| format!("원격 제어 창을 실행하지 못했어요: {e}"))?;
    view.started().await?;
    views.insert(id, view);
    Ok(())
}
