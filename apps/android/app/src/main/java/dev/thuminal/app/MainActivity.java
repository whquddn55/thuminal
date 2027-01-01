package dev.thuminal.app;

import android.Manifest;
import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.webkit.JavascriptInterface;
import android.webkit.ValueCallback;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceError;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.FrameLayout;

import org.json.JSONObject;

import java.util.ArrayList;

import com.google.firebase.FirebaseApp;
import com.google.firebase.messaging.FirebaseMessaging;
import com.google.mlkit.vision.barcode.common.Barcode;
import com.google.mlkit.vision.codescanner.GmsBarcodeScanner;
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions;
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning;

/**
 * thuminal 안드로이드 앱. 데스크톱 데몬이 내는 웹 화면(원격 접속)을 WebView 로 띄우는 얇은 껍데기다.
 *
 * 컴퓨터 여러 대를 목록으로 기억한다 ({@link Hosts}). 첫 화면(assets/home.html)은 모든 컴퓨터에서 봐야 할 세션과
 * 최근 프로젝트를 모아 보인다. 컴퓨터가 하나면 바로 그 웹 화면으로 들어간다. 화면·터미널·키 줄은 모두 웹 화면이 그리고,
 * 앱은 뒤로 가기·클립보드·목록·알림만 이어 준다 (window.ThuminalApp, 첫 화면은 window.ThuminalHome).
 * 알림은 데몬이 FCM 으로 보내고 {@link PushService} 가 그린다.
 */
public class MainActivity extends Activity {
    private static final String HOME = "file:///android_asset/home.html";
    private static final int REQ_NOTIFY = 1;
    private static final int REQ_FILES = 2;
    private static final int REQ_SEND = 3;
    /** 웹 화면의 `<input type=file>` 이 고른 파일을 돌려줄 곳 */
    private ValueCallback<Uri[]> fileCallback;

    private WebView web;
    /** 지금 웹 화면으로 연 컴퓨터 주소. 첫 화면이면 null */
    private String current;
    /** 웹 화면이 알려 준 테마 색을 남기는 키 (Hosts.prefs) */
    static final String THEME_KEY = "theme";

    /** FCM 등록 토큰 (Firebase 설정 없이 빌드했으면 null) */
    private volatile String fcm;
    /** 이 앱 안에서 복사한 것도 PC 로 보낸다 */
    private final ClipboardManager.OnPrimaryClipChangedListener copied = () -> {
        if (hasWindowFocus()) Clips.meet(this);
    };

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        Hosts.migrate(this);
        startPush();
        // 한 대만 등록했으면 첫 화면을 거치지 않으므로 여기서도 나머지 컴퓨터를 받아 둔다 (다음에 켤 때 목록으로 뜬다)
        new Thread(() -> {
            for (Hosts.Host h : Hosts.list(this)) Hosts.syncPeers(this, h.url);
        }).start();
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        if (cm != null) cm.addPrimaryClipChangedListener(copied);
        if (handle(getIntent())) return;
        if (Hosts.list(this).size() == 1) showWeb(Hosts.list(this).get(0).url, 0);
        else showHome(null, null);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        handle(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        // 새 앱 버전이 있는지 본다 (6시간에 한 번). 있으면 첫 화면 · 웹 화면 설정이 알린다
        Updater.check(this, false, info -> runOnUiThread(() -> updateCall(info)));
        // 켜 둔 사이에 켜지거나 업데이트된 컴퓨터에도 맡긴다 (이미 맡긴 곳은 건너뛴다)
        String t = fcm;
        if (t != null) new Thread(() -> Hosts.registerAll(this, t, false)).start();
        // 알림을 놓쳤어도 기다리는 파일을 받는다
        Files.lookAll(this);
        if (web != null) {
            web.onResume();
            if (current == null) web.evaluateJavascript("window.thuminalRefresh && thuminalRefresh()", null);
            // 컴퓨터 화면이면 연결이 살아 있는지 보게 한다 (백그라운드 동안 끊긴 연결을 기다리지 않고 바로 다시 붙는다)
            else web.evaluateJavascript("window.thuminalResume && thuminalResume()", null);
        }
    }

    @Override
    public void onWindowFocusChanged(boolean focus) {
        super.onWindowFocusChanged(focus);
        // 클립보드는 초점을 얻은 뒤에야 보인다
        if (focus) Clips.meet(this);
    }

    @Override
    protected void onPause() {
        if (web != null && current == null) web.onPause();
        super.onPause();
    }

    /** 알림을 눌렀거나 thuminal://open?url=… 로 열었다. 다룬 인텐트면 true */
    private boolean handle(Intent intent) {
        if (intent == null) return false;
        if (Updater.handle(this, intent)) return true;
        if (PushService.ACTION_OPEN.equals(intent.getAction())) {
            Hosts.Host h = Hosts.find(this, intent.getStringExtra(PushService.EXTRA_HOST));
            if (h == null) return false;
            long session = intent.getLongExtra(PushService.EXTRA_SESSION, 0);
            // 같은 컴퓨터 화면이 열려 있으면 다시 읽지 않고 그 세션으로만 간다
            if (web != null && current != null && Hosts.originOf(current).equals(Hosts.originOf(h.url))) {
                web.evaluateJavascript("window.thuminalOpen && thuminalOpen(" + session + ")", null);
            } else {
                showWeb(h.url, session);
            }
            return true;
        }
        Uri data = intent.getData();
        if (data != null && "thuminal".equals(data.getScheme())) {
            String url = Hosts.normalize(data.getQueryParameter("url"));
            if (url != null) {
                showHome(url, null);
                return true;
            }
        }
        return false;
    }

    // ---- 알림 ----

    private void startPush() {
        PushService.channels(this);
        // google-services.json 없이 빌드했으면 Firebase 가 없다. 알림만 빠지고 나머지는 그대로 쓴다
        if (FirebaseApp.getApps(this).isEmpty()) return;
        FirebaseMessaging.getInstance().getToken().addOnSuccessListener(t -> {
            fcm = t;
            Hosts.prefs(this).edit().putString(Hosts.KEY_FCM, t).apply();
            new Thread(() -> Hosts.registerAll(this, t, false)).start();
        });
    }

    private boolean notifyAllowed() {
        return Build.VERSION.SDK_INT < 33 || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED;
    }

    @Override
    public void onRequestPermissionsResult(int code, String[] permissions, int[] results) {
        super.onRequestPermissionsResult(code, permissions, results);
        if (code == REQ_NOTIFY && web != null && current == null) web.evaluateJavascript("window.thuminalRefresh && thuminalRefresh()", null);
    }

    // ---- 화면 ----

    private void closeWeb() {
        if (web != null) {
            web.destroy();
            web = null;
        }
        current = null;
    }

    private WebView newWeb() {
        closeWeb();
        WebView w = new WebView(this);
        w.setBackgroundColor(getColor(R.color.bg));
        WebSettings s = w.getSettings();
        s.setJavaScriptEnabled(true);
        s.setDomStorageEnabled(true);
        s.setSupportZoom(false);
        s.setTextZoom(100);
        s.setMediaPlaybackRequiresUserGesture(false);
        w.setWebChromeClient(new FilesClient());
        web = w;
        return w;
    }

    /** 웹 화면의 파일 고르기 창 (대화 입력창의 사진 · 파일 붙이기) */
    private class FilesClient extends WebChromeClient {
        @Override
        public boolean onShowFileChooser(WebView view, ValueCallback<Uri[]> callback, FileChooserParams params) {
            if (fileCallback != null) fileCallback.onReceiveValue(null);
            fileCallback = callback;
            Intent intent = new Intent(Intent.ACTION_GET_CONTENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            String[] accept = params.getAcceptTypes();
            String type = accept != null && accept.length > 0 && !accept[0].isEmpty() ? accept[0] : "*/*";
            intent.setType(type);
            if (params.getMode() == FileChooserParams.MODE_OPEN_MULTIPLE) intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
            try {
                startActivityForResult(Intent.createChooser(intent, "사진 · 파일 붙이기"), REQ_FILES);
                return true;
            } catch (Exception e) {
                fileCallback = null;
                return false;
            }
        }
    }

    private static ArrayList<Uri> picked(Intent data) {
        ArrayList<Uri> uris = new ArrayList<>();
        ClipData clip = data == null ? null : data.getClipData();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) uris.add(clip.getItemAt(i).getUri());
        } else if (data != null && data.getData() != null) {
            uris.add(data.getData());
        }
        return uris;
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode == REQ_SEND) {
            if (resultCode == RESULT_OK && current != null) FilesService.send(this, current, picked(data));
            return;
        }
        if (requestCode != REQ_FILES) return;
        ValueCallback<Uri[]> callback = fileCallback;
        fileCallback = null;
        if (callback == null) return;
        if (resultCode != RESULT_OK || data == null) {
            callback.onReceiveValue(null);
            return;
        }
        ArrayList<Uri> uris = picked(data);
        callback.onReceiveValue(uris.isEmpty() ? null : uris.toArray(new Uri[0]));
    }

    /** 첫 화면: 컴퓨터 카드 + 모든 컴퓨터의 세션. add 가 있으면 그 주소를 넣는 창을 띄우고, error 가 있으면 위에 보인다 */
    private void showHome(String add, String error) {
        WebView w = newWeb();
        w.getSettings().setAllowFileAccess(true);
        w.addJavascriptInterface(new Home(), "ThuminalHome");
        w.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest req) {
                return true;
            }
        });
        setContentView(fitInsets(w));
        StringBuilder hash = new StringBuilder();
        if (add != null) hash.append("add=").append(Uri.encode(add));
        if (error != null) hash.append(hash.length() > 0 ? "&" : "").append("error=").append(Uri.encode(error));
        w.loadUrl(hash.length() > 0 ? HOME + "#" + hash : HOME);
    }

    /** 컴퓨터 웹 화면. 주소의 #token= 은 웹 화면이 받아 이 WebView 저장소(컴퓨터 주소마다 따로)에 남긴다 */
    private void showWeb(String url, long session) {
        WebView w = newWeb();
        current = url;
        w.addJavascriptInterface(new Bridge(), "ThuminalApp");
        String origin = Hosts.originOf(url);
        w.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest req) {
                Uri u = req.getUrl();
                // 데스크톱 주소 밖(문서 링크 등)은 폰 브라우저로 연다
                if (origin != null && !origin.equals(Hosts.originOf(u.toString()))) {
                    startActivity(new Intent(Intent.ACTION_VIEW, u));
                    return true;
                }
                return false;
            }

            @Override
            public void onReceivedError(WebView view, WebResourceRequest req, WebResourceError error) {
                if (req.isForMainFrame()) showHome(null, "컴퓨터에 연결하지 못했어요 (" + error.getDescription() + "). Tailscale이 켜져 있는지, 그 컴퓨터에서 원격 접속이 켜져 있는지 확인해 주세요.");
            }
        });
        setContentView(fitInsets(w));
        w.loadUrl(Hosts.openUrl(url, session, Hosts.list(this).size() > 1));
    }

    /**
     * 안드로이드 15 는 앱을 상태 표시줄·내비게이션 줄 밑까지 그린다 (edge-to-edge). 그 자리와 키보드 자리만큼 안쪽 여백을 준다.
     * 키보드가 뜨면 웹 화면이 그만큼 줄어 터미널 줄 수가 맞춰진다
     */
    private View fitInsets(View content) {
        FrameLayout frame = new FrameLayout(this);
        frame.setBackgroundColor(getColor(R.color.bg));
        frame.addView(content, new FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
        frame.setOnApplyWindowInsetsListener((v, insets) -> {
            Insets bars = insets.getInsets(WindowInsets.Type.systemBars() | WindowInsets.Type.ime() | WindowInsets.Type.displayCutout());
            v.setPadding(bars.left, bars.top, bars.right, bars.bottom);
            return WindowInsets.CONSUMED;
        });
        return frame;
    }

    private void openScreen(String url) {
        Hosts.Host h = Hosts.find(this, Hosts.originOf(url));
        ScreenActivity.start(this, url, h != null ? h.name : Hosts.defaultName(url));
    }

    private void scan() {
        GmsBarcodeScannerOptions options = new GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build();
        GmsBarcodeScanner scanner = GmsBarcodeScanning.getClient(this, options);
        scanner.startScan()
                .addOnSuccessListener(code -> {
                    String url = Hosts.normalize(code.getRawValue());
                    homeCall("onScan", url, url == null ? "thuminal 접속 주소가 든 QR이 아니에요: " + code.getRawValue() : null);
                })
                .addOnFailureListener(e -> homeCall("onScan", null, "QR을 찍지 못했어요: " + e.getMessage()));
    }

    /** 첫 화면의 함수를 글 인자들로 부른다 (null 은 null 로) */
    /** 업데이트 확인 결과를 지금 화면에 알린다 (첫 화면 onUpdate, 웹 화면 thuminalUpdate). info 가 null 이면 확인하지 못했다 */
    private void updateCall(String info) {
        homeCall("onUpdate", info);
        webCall("thuminalUpdate", info);
    }

    /** 설치 진행을 지금 화면에 알린다 ({@link Updater#install} 의 status) */
    private void updateStatus(String st) {
        runOnUiThread(() -> {
            homeCall("onUpdateStatus", st);
            webCall("thuminalUpdateStatus", st);
        });
    }

    /** 웹 화면(컴퓨터 화면)의 함수를 부른다. 첫 화면이면 하지 않는다 */
    private void webCall(String fn, String... args) {
        if (web == null || current == null) return;
        web.evaluateJavascript(jsCall(fn, args), null);
    }

    private static String jsCall(String fn, String... args) {
        StringBuilder js = new StringBuilder("window.").append(fn).append(" && ").append(fn).append("(");
        for (int i = 0; i < args.length; i++) {
            if (i > 0) js.append(",");
            js.append(args[i] == null ? "null" : JSONObject.quote(args[i]));
        }
        return js.append(")").toString();
    }

    private void homeCall(String fn, String... args) {
        if (web == null || current != null) return;
        web.evaluateJavascript(jsCall(fn, args), null);
    }

    @Override
    public void onBackPressed() {
        if (web == null) {
            moveTaskToBack(true);
        } else if (current == null) {
            // 첫 화면: 떠 있는 창이 있으면 닫고, 없으면 앱을 뒤로
            web.evaluateJavascript("window.thuminalBack ? thuminalBack() : false", r -> {
                if (!"true".equals(r)) moveTaskToBack(true);
            });
        } else if (web.canGoBack()) {
            web.goBack();
        } else if (Hosts.list(this).size() > 1) {
            showHome(null, null);
        } else {
            moveTaskToBack(true);
        }
    }

    @Override
    protected void onDestroy() {
        if (web != null) web.destroy();
        ClipboardManager cm = getSystemService(ClipboardManager.class);
        if (cm != null) cm.removePrimaryClipChangedListener(copied);
        super.onDestroy();
    }

    /** 두 화면이 함께 쓰는 앱 기능: 클립보드 공유 */
    private class Common {
        /** {@link Clips#state} */
        @JavascriptInterface
        public String clipState() {
            return Clips.state(MainActivity.this);
        }

        /** 이 폰과 PC 의 클립보드를 함께 쓸지. PC 들에도 신호를 보낼지 알린다 */
        @JavascriptInterface
        public void setClip(boolean on) {
            Clips.setOn(MainActivity.this, on);
            String t = fcm;
            if (t != null) new Thread(() -> Hosts.registerAll(MainActivity.this, t, false)).start();
        }

        /** 처음 안내를 보았다 */
        @JavascriptInterface
        public void clipTold() {
            Clips.told(MainActivity.this);
        }

        /** 빠른 설정에 [PC로 보내기]를 넣을지 묻는다 */
        @JavascriptInterface
        public void addClipTile() {
            runOnUiThread(() -> ClipTile.offer(MainActivity.this));
        }
    }

    /** 첫 화면이 부르는 앱 기능 (window.ThuminalHome) */
    private class Home extends Common {
        @JavascriptInterface
        public String hosts() {
            return Hosts.json(MainActivity.this).toString();
        }

        /** 앱 버전과 새 버전 (Updater.info JSON) */
        @JavascriptInterface
        public String update() {
            return Updater.info(MainActivity.this);
        }

        /** 지금 새 버전을 확인한다. 결과는 onUpdate(info) */
        @JavascriptInterface
        public void checkUpdate() {
            Updater.check(MainActivity.this, true, info -> runOnUiThread(() -> updateCall(info)));
        }

        /** 새 버전을 받아 설치 창을 띄운다. 진행은 onUpdateStatus(status) */
        @JavascriptInterface
        public void installUpdate() {
            runOnUiThread(() -> Updater.install(MainActivity.this, MainActivity.this::updateStatus));
        }

        /** 안드로이드 앱 알림 설정 (알림 종류마다 끄고 켠다) */
        @JavascriptInterface
        public void openNotifySettings() {
            startActivity(new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, getPackageName()));
        }

        /** 웹 화면이 마지막으로 알려 준 테마 색 (JSON, 없으면 빈 글). 첫 화면이 같은 색으로 그린다 */
        @JavascriptInterface
        public String theme() {
            return Hosts.prefs(MainActivity.this).getString(THEME_KEY, "");
        }

        /** 컴퓨터 요약을 받아 `onSummary(origin, code, body)` 로 돌려준다. 받으면 알림 토큰도 맡긴다 */
        @JavascriptInterface
        public void summary(String url) {
            new Thread(() -> {
                Hosts.Reply r = Hosts.summary(url);
                Hosts.syncName(MainActivity.this, url, r);
                if (r.code == 200 && fcm != null) Hosts.registerPush(MainActivity.this, url, fcm, false);
                runOnUiThread(() -> homeCall("onSummary", Hosts.originOf(url), String.valueOf(r.code), r.body));
                // 그 컴퓨터가 아는 같은 계정 컴퓨터가 더 있으면 목록에 넣고 첫 화면이 다시 읽게 한다
                if (r.code == 200 && Hosts.syncPeers(MainActivity.this, url)) runOnUiThread(() -> homeCall("onHosts"));
            }).start();
        }

        /** 이 컴퓨터의 새 결과들을 읽은 것으로 한다 (세션 번호 JSON 배열) */
        @JavascriptInterface
        public void seen(String url, String ids) {
            new Thread(() -> Hosts.seen(url, ids)).start();
        }

        @JavascriptInterface
        public void open(String url, String session) {
            long id;
            try {
                id = Long.parseLong(session);
            } catch (NumberFormatException e) {
                id = 0;
            }
            long s = id;
            runOnUiThread(() -> showWeb(url, s));
        }

        /**
         * 컴퓨터를 목록에 넣는다. 이름은 그 컴퓨터가 정한 것을 받아 쓴다 (옛 데몬이거나 지금 연결되지 않으면 이미 있던 이름이나 주소).
         * 이미 있으면 접속 주소만 바꾼다. 끝나면 onAdded(오류 글 또는 null)
         */
        @JavascriptInterface
        public void add(String url) {
            String u = Hosts.normalize(url);
            if (u == null) {
                runOnUiThread(() -> homeCall("onAdded", "http:// 로 시작하는 주소를 넣어 주세요"));
                return;
            }
            new Thread(() -> {
                Hosts.Reply r = Hosts.summary(u);
                if (r.code == 401) {
                    runOnUiThread(() -> homeCall("onAdded", Hosts.DENIED));
                    return;
                }
                Hosts.Host old = Hosts.find(MainActivity.this, Hosts.originOf(u));
                String name = Hosts.nameIn(r);
                if (name == null) name = old != null ? old.name : Hosts.defaultName(u);
                Hosts.put(MainActivity.this, name, u);
                String t = fcm;
                if (t != null) Hosts.registerPush(MainActivity.this, u, t, true);
                runOnUiThread(() -> homeCall("onAdded", (String) null));
            }).start();
        }

        /** 그 컴퓨터의 화면을 보고 조작한다 */
        @JavascriptInterface
        public void remote(String url) {
            runOnUiThread(() -> openScreen(url));
        }

        /** 그 컴퓨터 이름을 바꾼다. 끝나면 onRenamed(오류 글 또는 null) */
        @JavascriptInterface
        public void rename(String url, String name) {
            String n = name == null ? "" : name.trim();
            if (n.isEmpty()) return;
            new Thread(() -> {
                String err = Hosts.rename(MainActivity.this, url, n);
                runOnUiThread(() -> homeCall("onRenamed", err));
            }).start();
        }

        @JavascriptInterface
        public void remove(String url) {
            Hosts.remove(MainActivity.this, url);
        }

        @JavascriptInterface
        public void scan() {
            runOnUiThread(MainActivity.this::scan);
        }

        /** "on" 알림 허용 · "off" 막힘 · "none" 이 빌드에 알림이 없다 */
        @JavascriptInterface
        public String notifyState() {
            if (FirebaseApp.getApps(MainActivity.this).isEmpty()) return "none";
            return notifyAllowed() ? "on" : "off";
        }

        @JavascriptInterface
        public void allowNotify() {
            runOnUiThread(() -> {
                if (Build.VERSION.SDK_INT >= 33 && !shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS)
                        && Hosts.prefs(MainActivity.this).getBoolean("asked_notify", false)) {
                    // 두 번 거절하면 권한 창이 더는 뜨지 않는다. 앱 알림 설정을 연다
                    startActivity(new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, getPackageName()));
                    return;
                }
                Hosts.prefs(MainActivity.this).edit().putBoolean("asked_notify", true).apply();
                if (Build.VERSION.SDK_INT >= 33) requestPermissions(new String[] {Manifest.permission.POST_NOTIFICATIONS}, REQ_NOTIFY);
            });
        }
    }

    /** 웹 화면이 부르는 앱 기능 (window.ThuminalApp) */
    private class Bridge extends Common {
        /** 클립보드 글. WebView 의 navigator.clipboard 는 권한 창 없이 막힌다 */
        @JavascriptInterface
        public String clipboardText() {
            ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null || !cm.hasPrimaryClip()) return "";
            ClipData clip = cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) return "";
            CharSequence t = clip.getItemAt(0).coerceToText(MainActivity.this);
            return t == null ? "" : t.toString();
        }

        @JavascriptInterface
        public void copyText(String text) {
            ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("thuminal", text));
        }

        /** 지금 컴퓨터를 목록에서 지우고 첫 화면으로 (웹 화면이 이미 물어봤다) */
        @JavascriptInterface
        public void forget() {
            runOnUiThread(() -> {
                String url = current;
                if (url != null) Hosts.remove(MainActivity.this, url);
                if (web != null) web.clearCache(false);
                showHome(null, null);
            });
        }

        /** 지금 컴퓨터의 화면을 보고 조작한다 */
        @JavascriptInterface
        public void remoteControl() {
            runOnUiThread(() -> {
                if (current != null) openScreen(current);
            });
        }

        /** 보낼 파일을 골라 지금 컴퓨터로 보낸다 */
        @JavascriptInterface
        public void sendFiles() {
            runOnUiThread(() -> {
                Intent pick = new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
                try {
                    startActivityForResult(pick, REQ_SEND);
                } catch (android.content.ActivityNotFoundException e) {
                    Clips.toast(MainActivity.this, "파일을 고를 앱이 없어요");
                }
            });
        }

        /** 지금 컴퓨터가 이 폰으로 보낸 것을 받는다 */
        @JavascriptInterface
        public void takeFiles(String id) {
            runOnUiThread(() -> {
                if (current != null) FilesService.take(MainActivity.this, current, id);
            });
        }

        /** 첫 화면으로 (다른 컴퓨터를 고르거나 더한다) */
        @JavascriptInterface
        public void changeServer() {
            runOnUiThread(() -> showHome(null, null));
        }

        /** 앱 버전과 새 버전 (Updater.info JSON) */
        @JavascriptInterface
        public String updateInfo() {
            return Updater.info(MainActivity.this);
        }

        /** 지금 새 버전을 확인한다. 결과는 thuminalUpdate(info) */
        @JavascriptInterface
        public void checkUpdate() {
            Updater.check(MainActivity.this, true, info -> runOnUiThread(() -> updateCall(info)));
        }

        /** 새 버전을 받아 설치 창을 띄운다. 진행은 thuminalUpdateStatus(status) */
        @JavascriptInterface
        public void installUpdate() {
            runOnUiThread(() -> Updater.install(MainActivity.this, MainActivity.this::updateStatus));
        }

        /** 안드로이드 앱 알림 설정 (알림 종류마다 끄고 켠다) */
        @JavascriptInterface
        public void openNotifySettings() {
            startActivity(new Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE, getPackageName()));
        }

        /** 웹 화면의 테마 색 (JSON). 남겨 두었다가 첫 화면이 같은 색으로 그린다 */
        @JavascriptInterface
        public void setTheme(String json) {
            Hosts.prefs(MainActivity.this).edit().putString(THEME_KEY, json).apply();
        }
    }
}
