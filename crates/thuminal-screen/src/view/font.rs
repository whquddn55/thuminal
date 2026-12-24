//! 막대와 안내 글에 쓸 한글 글꼴을 이 컴퓨터에서 찾는다. 앱에 글꼴을 넣지 않는다.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

/// 흔한 자리부터 본다. 글꼴 폴더를 다 훑으면 글꼴이 많은 컴퓨터에서 창이 늦게 뜬다
const FILES: &[&str] = &[
    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    "C:\\Windows\\Fonts\\malgun.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/nanum/NanumGothic.ttf",
];
const FAMILIES: &[&str] = &["Apple SD Gothic Neo", "Malgun Gothic", "Noto Sans CJK KR", "Noto Sans KR", "Pretendard", "NanumGothic", "Nanum Gothic", "UnDotum", "Baekmuk Gulim"];

pub fn fonts() -> FontDefinitions {
    let mut all = FontDefinitions::default();
    if let Some(korean) = korean() {
        all.font_data.insert("korean".into(), Arc::new(korean));
        // 한글 글꼴을 맨 앞에 둬 숫자 · 영문도 같은 글꼴로 그린다
        all.families.entry(FontFamily::Proportional).or_default().insert(0, "korean".into());
        all.families.entry(FontFamily::Monospace).or_default().push("korean".into());
    }
    all
}

fn korean() -> Option<FontData> {
    let mut db = fontdb::Database::new();
    for f in FILES.iter().filter(|f| std::path::Path::new(f).is_file()) {
        let _ = db.load_font_file(f);
        if let Some(found) = pick(&db) {
            return Some(found);
        }
    }
    db.load_system_fonts();
    pick(&db)
}

fn pick(db: &fontdb::Database) -> Option<FontData> {
    let id = FAMILIES.iter().find_map(|name| db.query(&fontdb::Query { families: &[fontdb::Family::Name(name)], ..Default::default() }))?;
    db.with_face_data(id, |data, index| FontData { index, ..FontData::from_owned(data.to_vec()) })
}
