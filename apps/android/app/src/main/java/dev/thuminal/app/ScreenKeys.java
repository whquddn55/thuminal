package dev.thuminal.app;

import android.content.Context;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.View;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;
import android.view.inputmethod.InputMethodManager;

/** 폰 자판을 받는 보이지 않는 칸. 다 만든 글자만 보내고, 만드는 중인 글자는 알려만 준다 */
final class ScreenKeys extends View {
    interface Typed {
        void text(String text);

        void key(String code, boolean down);

        void scan(int evdev, boolean down);

        /** 만드는 중인 글자. 없으면 빈 글 */
        void composing(String text);
    }

    private final Typed typed;
    private Line line;

    ScreenKeys(Context c, Typed typed) {
        super(c);
        this.typed = typed;
        setFocusable(true);
        setFocusableInTouchMode(true);
        setDefaultFocusHighlightEnabled(false);
    }

    void toggle(boolean on) {
        InputMethodManager m = getContext().getSystemService(InputMethodManager.class);
        requestFocus();
        if (on) m.showSoftInput(this, 0);
        else m.hideSoftInputFromWindow(getWindowToken(), 0);
    }

    /** 만드는 중인 글자를 바로 보낸다. 키 줄이나 화면을 누른 것보다 앞서 들어가야 한다 */
    void flush() {
        if (line == null || line.making.isEmpty()) return;
        line.finishComposingText();
        getContext().getSystemService(InputMethodManager.class).restartInput(this);
    }

    @Override
    public boolean onCheckIsTextEditor() {
        return true;
    }

    @Override
    public InputConnection onCreateInputConnection(EditorInfo info) {
        info.inputType = InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        info.imeOptions = EditorInfo.IME_ACTION_NONE | EditorInfo.IME_FLAG_NO_FULLSCREEN | EditorInfo.IME_FLAG_NO_EXTRACT_UI | EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING;
        line = new Line();
        return line;
    }

    private final class Line extends BaseInputConnection {
        private String making = "";

        Line() {
            super(ScreenKeys.this, false);
        }

        private void making(String s) {
            making = s;
            typed.composing(s);
        }

        @Override
        public boolean setComposingText(CharSequence text, int at) {
            making(text.toString());
            return true;
        }

        @Override
        public boolean commitText(CharSequence text, int at) {
            making("");
            if (text.length() > 0) typed.text(text.toString());
            return true;
        }

        @Override
        public boolean finishComposingText() {
            String s = making;
            making("");
            if (!s.isEmpty()) typed.text(s);
            return true;
        }

        /** 이미 보낸 글자를 자판이 고칠 수 없게 한다 */
        @Override
        public boolean setComposingRegion(int start, int end) {
            return true;
        }

        @Override
        public CharSequence getTextBeforeCursor(int n, int flags) {
            return "";
        }

        @Override
        public boolean deleteSurroundingText(int before, int after) {
            if (!making.isEmpty()) return true;
            for (int i = 0; i < before; i++) tap("Backspace");
            for (int i = 0; i < after; i++) tap("Delete");
            return true;
        }

        @Override
        public boolean performEditorAction(int action) {
            finishComposingText();
            tap("Enter");
            return true;
        }

        @Override
        public boolean sendKeyEvent(KeyEvent e) {
            if (e.getAction() == KeyEvent.ACTION_DOWN) finishComposingText();
            return pressed(e);
        }
    }

    private void tap(String code) {
        typed.key(code, true);
        typed.key(code, false);
    }

    /** 폰에 붙인 자판이면 자리를, 화면 자판이면 뜻을 보낸다. 다루지 않는 키(뒤로 · 음량)면 거짓 */
    private boolean pressed(KeyEvent e) {
        boolean down = e.getAction() == KeyEvent.ACTION_DOWN;
        if (e.isSystem() || (!down && e.getAction() != KeyEvent.ACTION_UP)) return false;
        String code = codeOf(e.getKeyCode());
        if (e.getScanCode() > 0 && e.getDevice() != null && !e.getDevice().isVirtual()) {
            // 누르고 있는 것은 상대가 되풀이한다
            if (e.getRepeatCount() == 0) typed.scan(e.getScanCode(), down);
        } else if (code != null) {
            typed.key(code, down);
        } else if (down && e.getUnicodeChar() > 0) {
            typed.text(new String(Character.toChars(e.getUnicodeChar())));
        }
        return true;
    }

    @Override
    public boolean onKeyDown(int k, KeyEvent e) {
        return pressed(e) || super.onKeyDown(k, e);
    }

    @Override
    public boolean onKeyUp(int k, KeyEvent e) {
        return pressed(e) || super.onKeyUp(k, e);
    }

    private static String codeOf(int k) {
        switch (k) {
            case KeyEvent.KEYCODE_DEL: return "Backspace";
            case KeyEvent.KEYCODE_FORWARD_DEL: return "Delete";
            case KeyEvent.KEYCODE_ENTER: return "Enter";
            case KeyEvent.KEYCODE_TAB: return "Tab";
            case KeyEvent.KEYCODE_ESCAPE: return "Escape";
            case KeyEvent.KEYCODE_DPAD_UP: return "ArrowUp";
            case KeyEvent.KEYCODE_DPAD_DOWN: return "ArrowDown";
            case KeyEvent.KEYCODE_DPAD_LEFT: return "ArrowLeft";
            case KeyEvent.KEYCODE_DPAD_RIGHT: return "ArrowRight";
            case KeyEvent.KEYCODE_MOVE_HOME: return "Home";
            case KeyEvent.KEYCODE_MOVE_END: return "End";
            case KeyEvent.KEYCODE_PAGE_UP: return "PageUp";
            case KeyEvent.KEYCODE_PAGE_DOWN: return "PageDown";
            default: return null;
        }
    }
}
