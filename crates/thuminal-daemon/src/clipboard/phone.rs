//! 폰과 클립보드를 함께 쓴다 (`/api/clip`, 안드로이드 앱의 `Clips.java`).
//!
//! 폰에는 데몬이 없어 기록을 맞추지 않는다. 폰은 가장 최근 것 하나만 받고, 자기가 복사한 것을 컴퓨터 한 대에 준다.
//! 나머지 컴퓨터에는 그 컴퓨터가 퍼뜨린다.
//!
//! - **컴퓨터 → 폰**: 여기서 복사하면 FCM 으로 "새것이 있다"는 신호만 보낸다 (push.rs). 구글 서버에 내용을 맡기지 않고, 폰이
//!   Tailscale 로 와서 받아 간다. 신호는 복사한 컴퓨터만 보낸다 (폰은 모든 컴퓨터에 토큰을 맡겨 두므로 서로 보내면 겹친다).
//! - **폰 → 컴퓨터**: 안드로이드는 화면에 떠 있지 않은 앱에 클립보드를 보여 주지 않는다. 그래서 폰이 보내는 때는 사용자가
//!   고르거나 앱을 열었을 때다. 여기서는 이 컴퓨터에서 복사한 것과 똑같이 남긴다.

use tokio::sync::Notify;

use super::*;

/// 폰 클립보드에 넣을 가장 큰 그림
const PICTURE: u64 = 20 * 1024 * 1024;
/// 폰이 클립보드에서 알아보는 그림
const PICTURES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
/// 기록에 남기는 폰 이름의 길이
const NAME: usize = 40;

#[derive(Default)]
pub struct Phones {
    /// 이 컴퓨터에서 새것을 복사했다
    pub copied: Notify,
    /// 폰이 가장 최근 것을 읽어 갔다
    pub fetched: Notify,
    /// 그 새것을 준 폰의 FCM 토큰. 준 폰에는 신호를 보내지 않는다
    sender: Mutex<Option<String>>,
}

impl Phones {
    pub(super) fn tell(&self, sender: Option<String>) {
        *self.sender.lock().unwrap() = sender;
        self.copied.notify_one();
    }

    pub fn sender(&self) -> Option<String> {
        self.sender.lock().unwrap().clone()
    }
}

/// 복사 하나의 이름. 어느 컴퓨터에 물어도 같아, 폰이 이미 넣은 것인지 안다 (같은 내용을 다시 복사한 것은 다른 이름이다)
fn key(c: &Copy) -> String {
    let ClipRef { origin, seq } = c.key();
    format!("{origin}:{seq}")
}

/// 폰이 준 것
pub enum FromPhone {
    Text(String),
    /// `clipboard/in/` 아래에 받아 둔 파일들
    Files(Vec<PathBuf>),
}

impl Clipboard {
    /// 폰이 준 것을 둘 새 폴더. 다 쓰면 부르는 쪽이 지운다
    pub fn inbox(&self) -> Result<PathBuf> {
        let dir = self.store()?.dir.join("in").join(crate::remote::random_hex(8));
        std::fs::create_dir_all(&dir).map_err(|e| format!("받은 내용을 저장하지 못했어요: {e}"))?;
        Ok(dir)
    }

    /// 폰이 한 번에 줄 수 있는 크기
    pub fn phone_max(&self) -> u64 {
        self.auto_max()
    }

    /// 지금 폰과 주고받을 수 있는지. 아니면 까닭
    pub fn open_to_phones(&self) -> Result<()> {
        self.store()?;
        if !self.on() {
            return Err("컴퓨터의 클립보드 공유가 꺼져 있어요".into());
        }
        if self.state.lock().unwrap().paused {
            return Err("컴퓨터의 클립보드 공유를 잠시 멈춰 두었어요".into());
        }
        Ok(())
    }

    /// 폰이 읽어 가는 가장 최근 것. 폰 클립보드에 넣지 못하는 것(파일, 아주 긴 글)은 종류만 알린다
    pub fn newest_for_phone(&self) -> serde_json::Value {
        self.phones.fetched.notify_one();
        if self.open_to_phones().is_err() {
            return serde_json::json!({ "on": false });
        }
        let clip = self.store.as_ref().ok().and_then(|store| store.newest().map(|c| (store, c))).map(|(store, c)| {
            let mut out = serde_json::json!({ "key": key(&c), "age": now_ms().saturating_sub(c.at), "kind": "other" });
            let picture = match (&c.content.png, &c.content.files[..]) {
                (Some(png), _) => Some((png, "image/png")),
                (None, [ClipFile { blob: Some(b), path, .. }]) => Some((b, media::content_type(path))),
                _ => None,
            };
            if c.content.kind == ClipKind::Text && c.content.text_part.is_none() {
                out["kind"] = "text".into();
                out["text"] = c.content.text.into();
            } else if let Some((b, kind)) = picture.filter(|(b, kind)| PICTURES.contains(kind) && b.size <= PICTURE && store.find_blob(&b.hash).is_some()) {
                out["kind"] = "image".into();
                out["hash"] = b.hash.as_str().into();
                out["type"] = kind.into();
            }
            out
        });
        serde_json::json!({ "on": true, "clip": clip })
    }

    /// 폰이 준 것을 여기서 복사한 것처럼 남기고 이 컴퓨터 클립보드에도 넣는다. 그 기록의 이름을 돌려준다.
    /// `sender` 는 그 폰의 FCM 토큰(없으면 빈 글), `name` 은 기록에 보일 폰 이름이다
    pub fn from_phone(&self, what: FromPhone, name: &str, sender: &str) -> Result<String> {
        self.open_to_phones()?;
        let store = self.store()?;
        // 담은 내용이 줄을 넣기 전에 정리되지 않게 한다
        let hold = store.blobs.read().unwrap();
        let mut content = match what {
            FromPhone::Text(text) if text.is_empty() => return Err("보낼 내용이 비었어요".into()),
            FromPhone::Text(text) => text_content(store, text, None)?,
            FromPhone::Files(paths) => files::snapshot(store, &paths, u64::MAX)?.0,
        };
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(NAME).collect();
        content.from = Some(if name.is_empty() { "폰".into() } else { name });
        // 답을 받지 못한 폰이 같은 것을 다시 보냈다
        if let Some(c) = store.newest().filter(|c| c.content.print == content.print) {
            return Ok(key(&c));
        }
        let now = now_ms();
        let id = store.add(vec![ClipChange::Copy { content, pin: None }], &[], now, now)?;
        drop(hold);
        self.state.lock().unwrap().dirty = true;
        self.changed(true);
        self.phones.tell(Some(sender.into()));
        self.settle();
        info!(event = "clipboard_from_phone");
        Ok(key(&self.get(id)?))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::desk;
    use super::*;

    #[test]
    fn a_phone_gives_and_takes() {
        let mut d = desk();
        let newest = |d: &super::super::tests::Desk| d.clip.newest_for_phone()["clip"].clone();
        assert!(newest(&d).is_null());
        d.copy("컴퓨터에서").unwrap();
        assert_eq!(d.clip.phones.sender(), None);
        assert_eq!((newest(&d)["kind"].as_str(), newest(&d)["text"].as_str()), (Some("text"), Some("컴퓨터에서")));

        // 폰이 준 글은 이 컴퓨터 클립보드에 들어가고 폰 이름으로 남는다
        let key = d.clip.from_phone(FromPhone::Text("폰에서".into()), " 내\n폰 ", "t1").unwrap();
        assert_eq!(d.put().unwrap().text.unwrap(), "폰에서");
        let top = d.list().remove(0);
        assert_eq!((top.device_name.as_str(), top.mine), ("내폰", false));
        assert_eq!(newest(&d)["key"], key);
        assert_eq!(d.clip.phones.sender().as_deref(), Some("t1"), "준 폰에는 알리지 않는다");
        d.clip.from_phone(FromPhone::Text("폰에서".into()), "내 폰", "t1").unwrap();
        assert_eq!(d.list().len(), 2, "다시 보낸 것은 한 번만 남는다");

        // 그림 파일 하나는 폰 클립보드에도 넣을 수 있고, 다른 파일은 종류만 안다
        let dir = d.clip.inbox().unwrap();
        for (name, kind) in [("a.jpg", "image"), ("b.pdf", "other")] {
            std::fs::write(dir.join(name), name).unwrap();
            d.clip.from_phone(FromPhone::Files(vec![dir.join(name)]), "", "t1").unwrap();
            assert_eq!(d.list()[0].device_name, "폰");
            assert_eq!(d.put().unwrap().files.len(), 1);
            assert_eq!(newest(&d)["kind"], kind);
        }

        d.clip.set(None, Some(true), None, None).unwrap();
        assert_eq!(d.clip.newest_for_phone(), serde_json::json!({ "on": false }), "멈춘 동안에는 주지도 받지도 않는다");
        assert!(d.clip.from_phone(FromPhone::Text("x".into()), "", "").is_err());
    }
}
