//! 지금 화면에 보이는 포인터 그림.

use objc2_app_kit::NSCursor;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, kCGColorSpaceSRGB};
use thuminal_screen_core::Cursor;

/// 손쉬운 사용에서 키운 포인터까지 담는 한도 (화소)
const LIMIT: f64 = 256.0;

/// 이 배율의 모니터에서 보이는 크기로 그린 포인터. macOS 가 알려 주지 않으면 화살표다
pub fn pointer(scale: f32) -> Option<Cursor> {
    // 다른 앱의 포인터를 주는 공개 API 는 이것뿐이다. macOS 는 언젠가 nil 만 주겠다고 했다
    #[expect(deprecated)]
    let cursor = NSCursor::currentSystemCursor().unwrap_or_else(NSCursor::arrowCursor);
    let image = cursor.image();
    let (size, hot) = (image.size(), cursor.hotSpot());
    if size.width < 1.0 || size.height < 1.0 {
        return None;
    }
    let scale = (scale as f64).min(LIMIT / size.width.max(size.height));
    let (w, h) = ((size.width * scale).ceil() as usize, (size.height * scale).ceil() as usize);
    let mut rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
    // SAFETY: 살아 있는 사각형을 넘긴다. 그 크기에 맞는 (Retina 면 큰) 그림을 골라 준다
    let picture = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    let mut rgba = vec![0u8; w * h * 4];
    // SAFETY: 살아 있는 상수 글이다
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: 버퍼는 w × h × 4 바이트이고, 이 함수를 벗어나기 전에 context 를 놓는다
    let context = unsafe { CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), CGImageAlphaInfo::PremultipliedLast.0) }?;
    let whole = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
    CGContext::draw_image(Some(&context), whole, Some(&picture));
    drop(context);
    unmultiply(&mut rgba);
    let at = |v: f64, max: usize| (v * scale).round().clamp(0.0, max as f64 - 1.0) as u16;
    Some(Cursor { width: w as u16, height: h as u16, hot_x: at(hot.x, w), hot_y: at(hot.y, h), rgba })
}

/// CoreGraphics 는 알파를 곱한 값으로만 그린다. 와이어는 곱하지 않은 값이다
fn unmultiply(rgba: &mut [u8]) {
    for p in rgba.as_chunks_mut::<4>().0 {
        let a = p[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoes_the_alpha() {
        let mut p = [128, 64, 0, 128, 9, 9, 9, 255, 0, 0, 0, 0];
        unmultiply(&mut p);
        assert_eq!(p, [255, 128, 0, 128, 9, 9, 9, 255, 0, 0, 0, 0]);
    }
}
