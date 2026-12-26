package dev.thuminal.app;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Paint;
import android.graphics.RectF;
import android.view.HapticFeedbackConstants;
import android.view.MotionEvent;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewConfiguration;
import android.widget.FrameLayout;

/**
 * 상대 화면을 보이고 손짓을 마우스로 바꾼다.
 *
 * 터치패드 방식(처음): 한 손가락으로 끌면 포인터가 움직이고, 톡 치면 그 자리를 누른다. 톡 치고 바로 끌면 누른 채 끈다.
 * 직접 터치 방식: 손가락 자리가 곧 포인터 자리다. 끌면 누른 채 끈다.
 * 두 방식 모두 길게 누르기 · 두 손가락으로 톡 치기는 오른쪽 단추, 두 손가락으로 끌면 휠, 벌리고 오므리면 확대다.
 */
final class ScreenStage extends FrameLayout {
    interface Hands {
        void move(float x, float y);

        void button(float x, float y, String button, boolean down);

        void wheel(float dx, float dy);
    }

    private static final int NONE = 0, WAIT = 1, POINT = 2, DRAG = 3, TWO = 4, SCROLL = 5, PINCH = 6, DONE = 7;
    private static final float MOST_ZOOM = 6f;

    final SurfaceView video;
    private final PointerView pointer;
    private final Hands hands;
    private final float slop, dp;

    /** 다른 손짓이 아니라 손가락 자리를 곧 포인터 자리로 쓴다 */
    boolean direct;

    private int videoW, videoH;
    private float zoom = 1, panX, panY;
    private float px = 0.5f, py = 0.5f;
    private Bitmap cursor;
    private int hotX, hotY;

    private int state = NONE;
    private float downX, downY, lastX, lastY, span, lastSpan;
    private long tapAt;
    private float tapX, tapY;
    /** 톡 친 뒤 바로 다시 댔다. 끌면 누른 채 끈다 */
    private boolean again;
    private final Runnable longPress = this::longPressed;

    ScreenStage(Context c, Hands hands) {
        super(c);
        this.hands = hands;
        dp = getResources().getDisplayMetrics().density;
        slop = ViewConfiguration.get(c).getScaledTouchSlop();
        video = new SurfaceView(c);
        video.setPivotX(0);
        video.setPivotY(0);
        addView(video, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
        pointer = new PointerView(c);
        addView(pointer, new LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT));
    }

    // ---- 자리 ----

    void setVideoSize(int w, int h) {
        if (w == videoW && h == videoH) return;
        videoW = w;
        videoH = h;
        zoom = 1;
        requestLayout();
    }

    /** 그림. 비었으면 상대가 포인터를 숨긴 것이다 */
    void setCursor(Bitmap b, int x, int y) {
        cursor = b;
        hotX = x;
        hotY = y;
        pointer.invalidate();
    }

    /** 확대하지 않았을 때 영상 1픽셀이 차지하는 화면 픽셀 */
    private float fit() {
        return videoW == 0 || getWidth() == 0 ? 0 : Math.min((float) getWidth() / videoW, (float) getHeight() / videoH);
    }

    @Override
    protected void onMeasure(int w, int h) {
        super.onMeasure(w, h);
        if (videoW == 0) return;
        float f = Math.min((float) getMeasuredWidth() / videoW, (float) getMeasuredHeight() / videoH);
        video.measure(MeasureSpec.makeMeasureSpec(Math.max(1, Math.round(videoW * f)), MeasureSpec.EXACTLY), MeasureSpec.makeMeasureSpec(Math.max(1, Math.round(videoH * f)), MeasureSpec.EXACTLY));
    }

    @Override
    protected void onLayout(boolean changed, int l, int t, int r, int b) {
        video.layout(0, 0, video.getMeasuredWidth(), video.getMeasuredHeight());
        pointer.layout(0, 0, r - l, b - t);
        place();
    }

    private void place() {
        float w = video.getWidth() * zoom, h = video.getHeight() * zoom;
        panX = w <= getWidth() ? (getWidth() - w) / 2 : clamp(panX, getWidth() - w, 0);
        panY = h <= getHeight() ? (getHeight() - h) / 2 : clamp(panY, getHeight() - h, 0);
        video.setScaleX(zoom);
        video.setScaleY(zoom);
        video.setTranslationX(panX);
        video.setTranslationY(panY);
        pointer.invalidate();
    }

    private void zoomAt(float x, float y, float by) {
        float next = clamp(zoom * by, 1, MOST_ZOOM);
        panX = x - (x - panX) * next / zoom;
        panY = y - (y - panY) * next / zoom;
        zoom = next;
        place();
    }

    /** 확대한 채 포인터가 가장자리로 가면 화면이 따라간다 */
    private void follow() {
        float edgeX = getWidth() * 0.15f, edgeY = getHeight() * 0.15f;
        float x = panX + px * video.getWidth() * zoom, y = panY + py * video.getHeight() * zoom;
        panX += clamp(x, edgeX, getWidth() - edgeX) - x;
        panY += clamp(y, edgeY, getHeight() - edgeY) - y;
        place();
    }

    private static float clamp(float v, float min, float max) {
        return Math.max(min, Math.min(max, v));
    }

    // ---- 손짓 ----

    private boolean inside(float x, float y) {
        return x >= panX && y >= panY && x < panX + video.getWidth() * zoom && y < panY + video.getHeight() * zoom;
    }

    private void pointAt(float x, float y) {
        float w = video.getWidth() * zoom, h = video.getHeight() * zoom;
        if (w <= 0 || h <= 0) return;
        px = clamp((x - panX) / w, 0, 1);
        py = clamp((y - panY) / h, 0, 1);
        pointer.invalidate();
    }

    private void slide(float dx, float dy) {
        float w = video.getWidth() * zoom, h = video.getHeight() * zoom;
        if (w <= 0 || h <= 0) return;
        // 천천히 움직이면 손가락만큼, 빠르면 더 멀리 간다
        float fast = 1 + Math.min(2f, (float) Math.hypot(dx, dy) / dp / 12);
        px = clamp(px + dx * fast / w, 0, 1);
        py = clamp(py + dy * fast / h, 0, 1);
        follow();
        hands.move(px, py);
    }

    private void click(String button) {
        hands.button(px, py, button, true);
        hands.button(px, py, button, false);
    }

    private void longPressed() {
        if (state != WAIT) return;
        state = DONE;
        performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        if (direct) pointAt(downX, downY);
        click("right");
    }

    @Override
    public boolean onTouchEvent(MotionEvent e) {
        if (videoW == 0) return true;
        float x = e.getX(), y = e.getY();
        switch (e.getActionMasked()) {
            case MotionEvent.ACTION_DOWN:
                // 직접 터치로 그림 밖을 누른 것은 가리킨 데가 없다
                if (direct && !inside(x, y)) {
                    state = DONE;
                    break;
                }
                state = WAIT;
                downX = lastX = x;
                downY = lastY = y;
                again = e.getEventTime() - tapAt < ViewConfiguration.getDoubleTapTimeout() && Math.hypot(x - tapX, y - tapY) < 48 * dp;
                postDelayed(longPress, ViewConfiguration.getLongPressTimeout());
                break;
            case MotionEvent.ACTION_POINTER_DOWN:
                removeCallbacks(longPress);
                if (state == DRAG) hands.button(px, py, "left", false);
                if (e.getPointerCount() == 2 && state != DONE) {
                    state = TWO;
                    span = lastSpan = spread(e);
                    downX = lastX = midX(e);
                    downY = lastY = midY(e);
                } else {
                    state = DONE;
                }
                break;
            case MotionEvent.ACTION_MOVE:
                if (state >= TWO) twoMoved(e);
                else oneMoved(x, y);
                break;
            case MotionEvent.ACTION_POINTER_UP:
                if (state == TWO) {
                    if (direct) pointAt(downX, downY);
                    click("right");
                }
                // 남은 손가락은 무엇도 하지 않는다
                state = DONE;
                break;
            case MotionEvent.ACTION_UP:
                removeCallbacks(longPress);
                if (state == WAIT) {
                    if (direct) pointAt(x, y);
                    click("left");
                    tapAt = e.getEventTime();
                    tapX = x;
                    tapY = y;
                } else if (state == DRAG) {
                    hands.button(px, py, "left", false);
                }
                state = NONE;
                break;
            case MotionEvent.ACTION_CANCEL:
                removeCallbacks(longPress);
                if (state == DRAG) hands.button(px, py, "left", false);
                state = NONE;
                break;
        }
        return true;
    }

    private void oneMoved(float x, float y) {
        if (state == WAIT) {
            if (Math.hypot(x - downX, y - downY) < slop) return;
            removeCallbacks(longPress);
            state = direct || again ? DRAG : POINT;
            if (direct) pointAt(downX, downY);
            if (state == DRAG) hands.button(px, py, "left", true);
        }
        if (state == POINT || state == DRAG) {
            if (direct) {
                pointAt(x, y);
                hands.move(px, py);
            } else {
                slide(x - lastX, y - lastY);
            }
        }
        lastX = x;
        lastY = y;
    }

    private void twoMoved(MotionEvent e) {
        if (e.getPointerCount() < 2 || state == DONE) return;
        float x = midX(e), y = midY(e), s = spread(e);
        if (state == TWO) {
            if (Math.abs(s - span) > slop * 2) state = PINCH;
            else if (Math.hypot(x - downX, y - downY) > slop) {
                state = SCROLL;
                if (direct) {
                    pointAt(downX, downY);
                    hands.move(px, py);
                }
            } else return;
        }
        if (state == PINCH) {
            panX += x - lastX;
            panY += y - lastY;
            zoomAt(x, y, s / Math.max(1, lastSpan));
        } else {
            // 내용이 손가락을 따라온다. 손가락 40dp 가 휠 한 칸이다
            hands.wheel((lastX - x) / dp / 40, (lastY - y) / dp / 40);
        }
        lastX = x;
        lastY = y;
        lastSpan = s;
    }

    private static float midX(MotionEvent e) {
        return (e.getX(0) + e.getX(1)) / 2;
    }

    private static float midY(MotionEvent e) {
        return (e.getY(0) + e.getY(1)) / 2;
    }

    private static float spread(MotionEvent e) {
        return (float) Math.hypot(e.getX(0) - e.getX(1), e.getY(0) - e.getY(1));
    }

    /** 상대 포인터를 영상 위에 그린다 (영상에는 포인터가 들어 있지 않다) */
    private final class PointerView extends View {
        private final Paint paint = new Paint(Paint.FILTER_BITMAP_FLAG);
        private final RectF to = new RectF();

        PointerView(Context c) {
            super(c);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            if (cursor == null) return;
            // 폰에 맞춰 줄이면 보이지 않으므로 가장 작아도 24dp 쯤으로 둔다
            float scale = Math.max(fit() * zoom, 24 * dp / Math.max(cursor.getWidth(), cursor.getHeight()));
            float x = panX + px * video.getWidth() * zoom - hotX * scale, y = panY + py * video.getHeight() * zoom - hotY * scale;
            to.set(x, y, x + cursor.getWidth() * scale, y + cursor.getHeight() * scale);
            canvas.drawBitmap(cursor, null, to, paint);
        }
    }
}
