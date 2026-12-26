package dev.thuminal.app;

import android.view.Surface;

/** 원격 제어의 연결과 영상 (Rust, crates/thuminal-screen-android). 번호 하나가 연결 하나다. 닫은 번호로 불러도 아무 일이 없다 */
final class Screen {
    static {
        System.loadLibrary("thuminal_screen_android");
    }

    private Screen() {}

    /** 연결을 시작한다. 시작하지 못하면 0 */
    static native long open(String base, String token);

    /** 그릴 곳. null 이면 영상을 받지 않는다 */
    static native void surface(long id, Surface surface);

    /** 시킬 것 하나 (JSON, Rust 의 session::Say) */
    static native void say(long id, String json);

    /** 포인터를 화면 안 자리(0~1)로 옮긴다 */
    static native void move(long id, float x, float y);

    /** 다음 소식(JSON, session::Tell)을 기다린다. 닫았으면 null. UI 스레드에서 부르지 않는다 */
    static native String next(long id);

    /** 포인터 그림: 가로 · 세로 · 기준점 x · y (u16 넷, 큰 자리 먼저) 뒤에 RGBA */
    static native byte[] cursor(long id);

    static native void close(long id);
}
