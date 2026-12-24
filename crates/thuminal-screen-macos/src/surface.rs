//! 화면 잡기 · 디코더가 주는 CVPixelBuffer. 하드웨어 인코더는 그대로 쓰고, 소프트웨어 인코더만 [`Surface::read`] 로 내려받는다.

use std::any::Any;
use std::slice;

use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow, CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use thuminal_screen_core::{Decoded, Result, ScreenError, Surface};

#[derive(Debug, Clone)]
pub struct Frame(pub CFRetained<CVPixelBuffer>);

// SAFETY: CVPixelBuffer 는 참조 수가 원자적이고, 내용은 잠그고 읽기만 한다
unsafe impl Send for Frame {}

impl Frame {
    pub fn size(&self) -> (u32, u32) {
        (CVPixelBufferGetWidth(&self.0) as u32, CVPixelBufferGetHeight(&self.0) as u32)
    }

    /// 밝기 · 색 두 판(NV12)이면 세 판(I420)으로 가른다
    pub fn planes(&self) -> Result<Decoded> {
        if CVPixelBufferGetPixelFormatType(&self.0) != kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange {
            return Err(ScreenError::Other("디코더가 모르는 형식을 줬다".into()));
        }
        let (width, height) = self.size();
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let locked = Locked::new(&self.0)?;
        let ((luma, stride), (chroma, chroma_stride)) = (locked.plane(0), locked.plane(1));
        let mut out = Decoded { width, height, y: Vec::with_capacity(w * h), u: Vec::with_capacity(cw * ch), v: Vec::with_capacity(cw * ch) };
        for row in luma.chunks(stride).take(h) {
            out.y.extend_from_slice(&row[..w]);
        }
        for row in chroma.chunks(chroma_stride).take(ch) {
            out.u.extend(row[..cw * 2].iter().step_by(2));
            out.v.extend(row[1..cw * 2].iter().step_by(2));
        }
        Ok(out)
    }
}

impl Surface for Frame {
    fn any(&self) -> &dyn Any {
        self
    }

    fn read(&self, out: &mut Vec<u8>) -> Result<usize> {
        let (w, h) = self.size();
        let (w, h) = (w as usize, h as usize);
        let locked = Locked::new(&self.0)?;
        out.clear();
        out.reserve(w * h * 4);
        #[allow(non_upper_case_globals)]
        match CVPixelBufferGetPixelFormatType(&self.0) {
            kCVPixelFormatType_32BGRA => {
                let (data, stride) = locked.packed();
                for row in data.chunks(stride).take(h) {
                    out.extend_from_slice(&row[..w * 4]);
                }
            }
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange => {
                let ((luma, stride), (chroma, chroma_stride)) = (locked.plane(0), locked.plane(1));
                for (y, row) in luma.chunks(stride).take(h).enumerate() {
                    let colors = &chroma[y / 2 * chroma_stride..];
                    for (x, &l) in row[..w].iter().enumerate() {
                        let c = x / 2 * 2;
                        out.extend_from_slice(&bgra(l, colors[c], colors[c + 1]));
                    }
                }
            }
            other => return Err(ScreenError::Other(format!("모르는 화면 형식이다: {other:#x}"))),
        }
        Ok(w * 4)
    }
}

/// BT.709 좁은 범위의 한 점을 BGRA 로
fn bgra(y: u8, u: u8, v: u8) -> [u8; 4] {
    let (y, u, v) = ((y as i32 - 16) * 76309, u as i32 - 128, v as i32 - 128);
    let to = |n: i32| ((n + 32768) >> 16).clamp(0, 255) as u8;
    [to(y + 138438 * u), to(y - 13975 * u - 34925 * v), to(y + 117489 * v), 255]
}

/// 읽는 동안 잠근 버퍼
struct Locked<'a>(&'a CVPixelBuffer);

impl<'a> Locked<'a> {
    fn new(b: &'a CVPixelBuffer) -> Result<Self> {
        // SAFETY: 살아 있는 버퍼를 읽기만 하려고 잠그고, 버릴 때 같은 옵션으로 푼다
        let e = unsafe { CVPixelBufferLockBaseAddress(b, CVPixelBufferLockFlags::ReadOnly) };
        if e == 0 { Ok(Self(b)) } else { Err(ScreenError::Other(format!("화면 그림을 읽지 못했다 ({e})"))) }
    }

    fn packed(&self) -> (&[u8], usize) {
        let stride = CVPixelBufferGetBytesPerRow(self.0);
        self.bytes(CVPixelBufferGetBaseAddress(self.0).cast(), stride, CVPixelBufferGetHeight(self.0))
    }

    fn plane(&self, i: usize) -> (&[u8], usize) {
        let stride = CVPixelBufferGetBytesPerRowOfPlane(self.0, i);
        self.bytes(CVPixelBufferGetBaseAddressOfPlane(self.0, i).cast(), stride, CVPixelBufferGetHeightOfPlane(self.0, i))
    }

    fn bytes(&self, base: *const u8, stride: usize, rows: usize) -> (&[u8], usize) {
        if base.is_null() {
            return (&[], 1);
        }
        // SAFETY: 잠근 동안 이 주소에는 줄 바이트 수 × 줄 수만큼 있다
        (unsafe { slice::from_raw_parts(base, stride * rows) }, stride)
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        // SAFETY: `new` 에서 같은 옵션으로 잠갔다
        unsafe { CVPixelBufferUnlockBaseAddress(self.0, CVPixelBufferLockFlags::ReadOnly) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_colors_like_the_viewer() {
        assert_eq!(bgra(16, 128, 128), [0, 0, 0, 255]);
        assert_eq!(bgra(235, 128, 128), [255, 255, 255, 255]);
        // 빨강 (BT.709: Y 63, Cb 102, Cr 240)
        let [b, g, r, _] = bgra(63, 102, 240);
        assert!(r >= 253 && g <= 2 && b <= 2, "{r} {g} {b}");
    }
}
