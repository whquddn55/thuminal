package dev.thuminal.app;

import android.app.Activity;
import android.content.ContentResolver;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;
import android.view.Gravity;
import android.widget.FrameLayout;
import android.widget.TextView;
import android.widget.Toast;

import java.util.ArrayList;
import java.util.List;

/**
 * 폰의 것을 PC 클립보드로 보낸다. 글 선택 메뉴 [PC로 복사], 공유 → thuminal, 빠른 설정 [PC로 보내기] 가 연다.
 * 보내는 동안 작은 글만 보이고 끝나면 저절로 닫힌다. 화면을 닫지 않고 기다려야 큰 파일을 보내는 중에 앱이 멈추지 않는다
 */
public class SendActivity extends Activity {
    /** 지금 폰 클립보드에 있는 것을 보낸다 ({@link ClipTile}) */
    static final String ACTION_CLIPBOARD = "dev.thuminal.app.SEND_CLIPBOARD";

    private boolean started;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        TextView t = new TextView(this);
        t.setText("PC로 보내는 중이에요…");
        t.setTextColor(getColor(R.color.fg));
        t.setBackgroundResource(R.drawable.bg_card);
        int p = Math.round(16 * getResources().getDisplayMetrics().density);
        t.setPadding(p * 3 / 2, p, p * 3 / 2, p);
        FrameLayout f = new FrameLayout(this);
        f.addView(t, new FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER));
        setContentView(f);
        if (!ACTION_CLIPBOARD.equals(getIntent().getAction())) start(getIntent());
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        // 클립보드는 초점을 얻은 뒤에야 읽힌다
        if (!focus || started || !ACTION_CLIPBOARD.equals(getIntent().getAction())) return;
        List<Uri> uris = new ArrayList<>();
        send(Clips.read(this, uris), uris, "폰에 복사해 둔 것이 없어요");
    }

    private void start(Intent i) {
        List<Uri> uris = new ArrayList<>();
        String action = String.valueOf(i.getAction());
        CharSequence text = null;
        if (Intent.ACTION_PROCESS_TEXT.equals(action)) {
            text = i.getCharSequenceExtra(Intent.EXTRA_PROCESS_TEXT);
        } else {
            if (Intent.ACTION_SEND_MULTIPLE.equals(action)) {
                ArrayList<Uri> many = i.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
                if (many != null) for (Uri u : many) add(uris, u);
            } else {
                add(uris, i.getParcelableExtra(Intent.EXTRA_STREAM));
            }
            if (uris.isEmpty()) text = i.getCharSequenceExtra(Intent.EXTRA_TEXT);
        }
        send(text == null || text.length() == 0 ? null : text.toString(), uris, "보낼 수 있는 내용이 아니에요");
    }

    /** 다른 앱이 준 주소다. 이 앱 안의 파일을 가리키는 것은 받지 않는다 */
    private void add(List<Uri> uris, Uri u) {
        if (u == null || !ContentResolver.SCHEME_CONTENT.equals(u.getScheme())) return;
        if (u.getAuthority() == null || u.getAuthority().endsWith(getPackageName() + ".files")) return;
        uris.add(u);
    }

    private void send(String text, List<Uri> uris, String none) {
        started = true;
        if (text == null && uris.isEmpty()) {
            end(none);
            return;
        }
        Clips.sendAsked(getApplicationContext(), text, uris, s -> end(s.host != null ? "PC에 복사했어요. 바로 붙여 넣을 수 있어요" : s.error));
    }

    private void end(String text) {
        Toast.makeText(getApplicationContext(), text, Toast.LENGTH_LONG).show();
        finish();
    }
}
