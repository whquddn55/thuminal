package dev.thuminal.app;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Insets;
import android.graphics.drawable.GradientDrawable;
import android.os.Bundle;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.Menu;
import android.view.SurfaceHolder;
import android.view.View;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.PopupMenu;
import android.widget.TextView;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.nio.ByteBuffer;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * 원격 제어: 컴퓨터 한 대의 화면을 보고 조작한다. 연결과 영상은 {@link Screen}(Rust), 손짓은 {@link ScreenStage}, 자판은 {@link ScreenKeys}.
 * 화면을 떠나면 연결을 끊고 돌아오면 다시 붙는다.
 */
public class ScreenActivity extends Activity implements ScreenStage.Hands, ScreenKeys.Typed, SurfaceHolder.Callback {
    private static final String EXTRA_URL = "url";
    private static final String EXTRA_NAME = "name";
    private static final String KEY_DIRECT = "screen_direct";

    private long id;
    private String name = "";
    private ScreenStage stage;
    private ScreenKeys keys;
    private TextView status, making;
    private LinearLayout cover;
    private TextView again;
    private boolean typing;
    /** 눌러 둔 보조 키. 다음 키 하나에 함께 눌린다 */
    private final Map<String, TextView> held = new LinkedHashMap<>();
    private TextView command;
    private JSONArray monitors = new JSONArray();
    /** 번호는 u32 라 int 에 들지 않는다 */
    private long monitor = -1;
    private boolean attention;

    static void start(Context c, String url, String name) {
        c.startActivity(new Intent(c, ScreenActivity.class).putExtra(EXTRA_URL, url).putExtra(EXTRA_NAME, name));
    }

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        name = getIntent().getStringExtra(EXTRA_NAME);
        if (name == null) name = "컴퓨터";

        stage = new ScreenStage(this, this);
        stage.direct = Hosts.prefs(this).getBoolean(KEY_DIRECT, false);
        stage.video.getHolder().addCallback(this);
        keys = new ScreenKeys(this, this);

        FrameLayout top = new FrameLayout(this);
        top.addView(stage, new FrameLayout.LayoutParams(-1, -1));
        top.addView(keys, new FrameLayout.LayoutParams(1, 1));
        top.addView(buildCover(), new FrameLayout.LayoutParams(-1, -1));
        making = label("", 18);
        making.setPadding(dp(12), dp(6), dp(12), dp(6));
        making.setBackground(round(0xFF2A2A37, 8));
        making.setVisibility(View.GONE);
        FrameLayout.LayoutParams at = new FrameLayout.LayoutParams(-2, -2, Gravity.BOTTOM | Gravity.CENTER_HORIZONTAL);
        at.bottomMargin = dp(8);
        top.addView(making, at);

        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setBackgroundColor(getColor(R.color.bg));
        root.addView(top, new LinearLayout.LayoutParams(-1, 0, 1));
        root.addView(buildBar(), new LinearLayout.LayoutParams(-1, dp(48)));
        root.setOnApplyWindowInsetsListener((v, insets) -> {
            Insets i = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.ime() | WindowInsets.Type.displayCutout());
            v.setPadding(i.left, i.top, i.right, i.bottom);
            typing = insets.isVisible(WindowInsets.Type.ime());
            return WindowInsets.CONSUMED;
        });
        setContentView(root);
        keys.requestFocus();
        bars(getResources().getConfiguration());
    }

    @Override
    public void onConfigurationChanged(Configuration c) {
        super.onConfigurationChanged(c);
        bars(c);
    }

    /** 가로로 눕히면 시스템 막대를 숨겨 화면을 넓게 쓴다. 가장자리를 쓸면 잠깐 나온다 */
    private void bars(Configuration c) {
        WindowInsetsController w = getWindow().getInsetsController();
        if (w == null) return;
        w.setSystemBarsBehavior(WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
        if (c.orientation == Configuration.ORIENTATION_LANDSCAPE) w.hide(WindowInsets.Type.systemBars());
        else w.show(WindowInsets.Type.systemBars());
    }

    @Override
    protected void onStart() {
        super.onStart();
        String url = getIntent().getStringExtra(EXTRA_URL);
        cover("연결하는 중", false);
        long now = Screen.open(Hosts.originOf(url), Hosts.tokenOf(url));
        id = now;
        if (now == 0) {
            cover("원격 제어를 시작하지 못했어요", false);
            return;
        }
        if (stage.video.getHolder().getSurface().isValid()) Screen.surface(now, stage.video.getHolder().getSurface());
        new Thread(() -> {
            String json;
            while ((json = Screen.next(now)) != null) {
                String j = json;
                runOnUiThread(() -> {
                    if (id == now) told(j);
                });
            }
        }, "screen-tells").start();
    }

    @Override
    protected void onStop() {
        Screen.close(id);
        id = 0;
        super.onStop();
    }

    @Override
    public void onWindowFocusChanged(boolean on) {
        super.onWindowFocusChanged(on);
        // 누른 채 다른 창으로 가면 상대에 눌린 키가 남는다
        if (!on) say("release_all");
    }

    // ---- 그릴 곳 ----

    @Override
    public void surfaceCreated(SurfaceHolder h) {
        Screen.surface(id, h.getSurface());
    }

    @Override
    public void surfaceChanged(SurfaceHolder h, int format, int w, int ht) {}

    @Override
    public void surfaceDestroyed(SurfaceHolder h) {
        Screen.surface(id, null);
    }

    // ---- 소식 ----

    private void told(String json) {
        try {
            JSONObject t = new JSONObject(json);
            switch (t.getString("type")) {
                case "connecting":
                    cover("연결하는 중", false);
                    break;
                case "connected":
                    command.setText("macos".equals(t.optString("os")) ? "⌘" : "windows".equals(t.optString("os")) ? "Win" : "Super");
                    attention = t.getJSONObject("can").optBoolean("secure_attention");
                    monitors(t);
                    break;
                case "monitors":
                    monitors(t);
                    break;
                case "size":
                    stage.setVideoSize(t.getInt("width"), t.getInt("height"));
                    cover.setVisibility(View.GONE);
                    break;
                case "delay":
                    // 연결이 끊겼다 이어지면 크기는 그대로라 여기서 걷는다
                    cover.setVisibility(View.GONE);
                    break;
                case "cursor":
                    cursor();
                    break;
                case "retrying":
                    cover(t.getString("message") + "\n다시 연결하고 있어요", true);
                    break;
                case "stopped":
                    cover(t.getString("message"), true);
                    break;
                case "notice":
                    if (cover.getVisibility() == View.VISIBLE) cover(t.getString("message"), false);
                    else android.widget.Toast.makeText(this, t.getString("message"), android.widget.Toast.LENGTH_LONG).show();
                    break;
            }
        } catch (JSONException ignored) {
        }
    }

    private void monitors(JSONObject t) throws JSONException {
        monitors = t.getJSONArray("monitors");
        monitor = t.optLong("monitor", -1);
    }

    private void cursor() {
        ByteBuffer b = ByteBuffer.wrap(Screen.cursor(id));
        int w = b.getShort() & 0xffff, h = b.getShort() & 0xffff, x = b.getShort() & 0xffff, y = b.getShort() & 0xffff;
        if (w == 0 || h == 0 || b.remaining() < w * h * 4) {
            stage.setCursor(null, 0, 0);
            return;
        }
        int[] argb = new int[w * h];
        for (int i = 0; i < argb.length; i++) {
            int p = b.getInt();
            argb[i] = p >>> 8 | p << 24;
        }
        stage.setCursor(Bitmap.createBitmap(argb, w, h, Bitmap.Config.ARGB_8888), x, y);
    }

    // ---- 시키기 ----

    private void say(String type, Object... fields) {
        try {
            JSONObject o = new JSONObject().put("type", type);
            for (int i = 0; i < fields.length; i += 2) o.put((String) fields[i], fields[i + 1]);
            Screen.say(id, o.toString());
        } catch (JSONException ignored) {
        }
    }

    @Override
    public void move(float x, float y) {
        Screen.move(id, x, y);
    }

    @Override
    public void button(float x, float y, String button, boolean down) {
        // Ctrl+클릭처럼 함께 누른다
        if (down) {
            keys.flush();
            for (String m : held.keySet()) if (on(m)) say("key", "code", m, "down", true);
        }
        say("button", "x", (double) x, "y", (double) y, "button", button, "down", down);
        if (!down) letGo(true);
    }

    @Override
    public void wheel(float dx, float dy) {
        say("wheel", "dx", (double) dx, "dy", (double) dy);
    }

    @Override
    public void text(String text) {
        JSONArray with = new JSONArray();
        for (String m : held.keySet()) if (on(m)) with.put(m);
        say("type", "text", text, "with", with);
        letGo(false);
    }

    @Override
    public void key(String code, boolean down) {
        if (down) for (String m : held.keySet()) if (on(m)) say("key", "code", m, "down", true);
        say("key", "code", code, "down", down);
        if (!down) letGo(true);
    }

    @Override
    public void scan(int evdev, boolean down) {
        say("scan", "evdev", evdev, "down", down);
    }

    @Override
    public void composing(String text) {
        making.setText(text);
        making.setVisibility(text.isEmpty() ? View.GONE : View.VISIBLE);
    }

    private boolean on(String m) {
        return held.get(m).isSelected();
    }

    /** 눌러 둔 보조 키를 놓는다. sent 면 상대에도 눌러 둔 것이다 */
    private void letGo(boolean sent) {
        for (String m : held.keySet()) {
            if (!on(m)) continue;
            if (sent) say("key", "code", m, "down", false);
            select(held.get(m), false);
        }
    }

    // ---- 화면 ----

    private int dp(float n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }

    private static GradientDrawable round(int color, float r) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(color);
        d.setCornerRadius(r * 3);
        return d;
    }

    private TextView label(String text, int sp) {
        TextView t = new TextView(this);
        t.setText(text);
        t.setTextSize(sp);
        t.setTextColor(getColor(R.color.fg));
        t.setGravity(Gravity.CENTER);
        return t;
    }

    private View buildCover() {
        cover = new LinearLayout(this);
        cover.setOrientation(LinearLayout.VERTICAL);
        cover.setGravity(Gravity.CENTER);
        cover.setBackgroundColor(getColor(R.color.bg));
        cover.setPadding(dp(32), 0, dp(32), 0);
        // 가린 동안 손짓이 밑으로 가지 않게 한다
        cover.setClickable(true);
        cover.addView(label(name, 18));
        status = label("", 14);
        status.setTextColor(getColor(R.color.muted));
        status.setPadding(0, dp(8), 0, dp(20));
        cover.addView(status);
        again = label("다시 연결", 15);
        again.setPadding(dp(20), dp(12), dp(20), dp(12));
        again.setBackground(round(0xFF2A2A37, 8));
        again.setOnClickListener(v -> say("retry"));
        cover.addView(again, new LinearLayout.LayoutParams(-2, -2));
        return cover;
    }

    private void cover(String text, boolean retry) {
        status.setText(text);
        again.setVisibility(retry ? View.VISIBLE : View.GONE);
        cover.setVisibility(View.VISIBLE);
    }

    private View buildBar() {
        LinearLayout row = new LinearLayout(this);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(dp(4), 0, dp(4), 0);
        add(row, "키보드", v -> keys.toggle(!typing));
        add(row, "메뉴", this::menu);
        modifier(row, "Ctrl", "ControlLeft");
        modifier(row, "Alt", "AltLeft");
        modifier(row, "Shift", "ShiftLeft");
        command = modifier(row, "Win", "SuperLeft");
        String[][] more = {{"Esc", "Escape"}, {"Tab", "Tab"}, {"←", "ArrowLeft"}, {"↓", "ArrowDown"}, {"↑", "ArrowUp"}, {"→", "ArrowRight"}, {"Enter", "Enter"}, {"⌫", "Backspace"},
                {"Del", "Delete"}, {"한/영", "Lang1"}, {"Home", "Home"}, {"End", "End"}, {"PgUp", "PageUp"}, {"PgDn", "PageDown"}};
        for (String[] k : more) add(row, k[0], v -> tap(k[1]));
        for (int i = 1; i <= 12; i++) {
            String f = "F" + i;
            add(row, f, v -> tap(f));
        }
        HorizontalScrollView bar = new HorizontalScrollView(this);
        bar.setHorizontalScrollBarEnabled(false);
        bar.addView(row, new FrameLayout.LayoutParams(-2, -1));
        return bar;
    }

    private void tap(String code) {
        keys.flush();
        key(code, true);
        key(code, false);
    }

    private TextView add(LinearLayout row, String text, View.OnClickListener on) {
        TextView t = label(text, 14);
        t.setMinWidth(dp(44));
        t.setPadding(dp(10), 0, dp(10), 0);
        t.setBackground(round(0xFF2A2A37, 6));
        // 단추를 눌러도 자판이 닫히지 않게 포커스를 가져가지 않는다
        t.setFocusable(false);
        t.setOnClickListener(v -> {
            v.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP);
            on.onClick(v);
        });
        LinearLayout.LayoutParams p = new LinearLayout.LayoutParams(-2, dp(38));
        p.setMargins(dp(3), 0, dp(3), 0);
        row.addView(t, p);
        return t;
    }

    private TextView modifier(LinearLayout row, String text, String code) {
        TextView t = add(row, text, v -> select((TextView) v, !v.isSelected()));
        held.put(code, t);
        return t;
    }

    private void select(TextView t, boolean on) {
        t.setSelected(on);
        t.setBackground(round(on ? getColor(R.color.accent) : 0xFF2A2A37, 6));
        t.setTextColor(getColor(on ? R.color.bg : R.color.fg));
    }

    private void menu(View from) {
        PopupMenu m = new PopupMenu(this, from);
        Menu all = m.getMenu();
        for (int i = 0; monitors.length() > 1 && i < monitors.length(); i++) {
            JSONObject o = monitors.optJSONObject(i);
            long which = o.optLong("id");
            all.add(1, Menu.NONE, 0, "모니터 " + (i + 1) + " · " + o.optString("name")).setCheckable(true).setChecked(which == monitor).setOnMenuItemClickListener(x -> {
                monitor = which;
                say("monitor", "id", which);
                return true;
            });
        }
        all.add(2, Menu.NONE, 0, "직접 터치").setCheckable(true).setChecked(stage.direct).setOnMenuItemClickListener(x -> {
            stage.direct = !stage.direct;
            Hosts.prefs(this).edit().putBoolean(KEY_DIRECT, stage.direct).apply();
            return true;
        });
        if (attention) {
            all.add(3, Menu.NONE, 0, "Ctrl+Alt+Del").setOnMenuItemClickListener(x -> {
                say("secure_attention");
                return true;
            });
        }
        all.add(4, Menu.NONE, 0, "연결 끊기").setOnMenuItemClickListener(x -> {
            finish();
            return true;
        });
        m.show();
    }
}
