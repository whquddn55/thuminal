package dev.thuminal.app;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipDescription;
import android.content.ClipboardManager;
import android.content.ContentResolver;
import android.content.Context;
import android.content.SharedPreferences;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.webkit.MimeTypeMap;
import android.widget.Toast;

import androidx.core.content.FileProvider;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.ExecutorCompletionService;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;

/**
 * 컴퓨터와 클립보드를 함께 쓴다 (데몬 쪽은 crates/thuminal-daemon/src/clipboard/phone.rs).
 *
 * - 컴퓨터 → 폰: 데몬이 FCM 으로 "새것이 있다"고만 알리면 ({@link PushService}) 그 컴퓨터에서 받아 클립보드에 넣는다. 안드로이드는
 *   뒤에 있는 앱이 클립보드에 넣는 것은 막지 않는다.
 * - 폰 → 컴퓨터: 뒤에 있는 앱은 클립보드를 읽지 못한다. 그래서 사용자가 고르거나 ({@link SendActivity}: 글 선택 메뉴 · 공유 ·
 *   빠른 설정) 앱을 열었을 때 ({@link #meet}) 보낸다. 켜져 있는 컴퓨터 한 대에 주면 거기서 나머지로 퍼진다.
 */
final class Clips {
    /** 우리가 넣은 것의 이름표. 컴퓨터로 되돌려 보내지 않는다 */
    private static final String LABEL = "thuminal-pc";
    private static final String KEY_ON = "clip_on";
    private static final String KEY_TOLD = "clip_told";
    /** 이미 다룬 폰 클립보드의 때 (ClipDescription.getTimestamp) */
    private static final String KEY_SEEN = "clip_seen";
    /** 마지막으로 넣었거나 보낸 기록의 이름 (데몬이 준다) */
    private static final String KEY_LAST = "clip_last";
    /** 앱을 열 때 저절로 보내는 가장 큰 그림. 모바일 데이터를 모르게 쓰지 않는다 */
    private static final long AUTO_MAX = 20L * 1024 * 1024;
    private static final long MAX = 200L * 1024 * 1024;
    private static final int MAX_FILES = 100;
    /** 창 초점이 잇달아 바뀔 때 컴퓨터에 다시 묻지 않는 시간 */
    private static final long MEET_EVERY_MS = 3000;
    /** 클립보드를 다루는 일은 차례대로 한다 */
    private static final ExecutorService ONE = Executors.newSingleThreadExecutor();
    private static final ExecutorService ASK = Executors.newCachedThreadPool();
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static long metAt;

    private Clips() {}

    // ---- 설정 ----

    static boolean on(Context c) {
        return Hosts.prefs(c).getBoolean(KEY_ON, true);
    }

    static void setOn(Context c, boolean on) {
        Hosts.prefs(c).edit().putBoolean(KEY_ON, on).putBoolean(KEY_TOLD, true).apply();
    }

    /** 화면에 보일 상태: {"on": …, "told": 처음 안내를 보았는지} */
    static String state(Context c) {
        SharedPreferences p = Hosts.prefs(c);
        try {
            return new JSONObject().put("on", on(c)).put("told", p.getBoolean(KEY_TOLD, false)).toString();
        } catch (JSONException e) {
            return "{}";
        }
    }

    static void told(Context c) {
        Hosts.prefs(c).edit().putBoolean(KEY_TOLD, true).apply();
    }

    // ---- 컴퓨터에 묻기 ----

    /** 답한 컴퓨터 하나 */
    private static final class Answer {
        final Hosts.Host host;
        final JSONObject body;
        /** 그 컴퓨터의 가장 최근 것. 없으면 null */
        final JSONObject clip;
        /** 그것을 복사한 때 (이 폰의 시계) */
        final long at;

        Answer(Hosts.Host host, JSONObject body) {
            this.host = host;
            this.body = body;
            clip = body.optJSONObject("clip");
            at = clip == null ? 0 : System.currentTimeMillis() - clip.optLong("age");
        }

        boolean on() {
            return body.optBoolean("on");
        }
    }

    /** 옛 데몬은 이 주소를 몰라 다른 것으로 답한다. 그러면 null */
    private static Answer ask(Hosts.Host h) {
        Hosts.Reply r = Hosts.request("GET", clipUrl(h, "") + "?token=" + Hosts.tokenOf(h.url), null);
        if (r.code != 200) return null;
        try {
            JSONObject o = new JSONObject(r.body);
            return o.has("on") ? new Answer(h, o) : null;
        } catch (JSONException e) {
            return null;
        }
    }

    private static String clipUrl(Hosts.Host h, String path) {
        return Hosts.originOf(h.url) + "/api/clip" + path;
    }

    /** 모든 컴퓨터에 한꺼번에 묻는다. first 면 공유가 켜진 첫 컴퓨터가 답하는 대로 끝낸다 */
    private static List<Answer> askAll(Context c, boolean first) {
        ExecutorCompletionService<Answer> all = new ExecutorCompletionService<>(ASK);
        List<Hosts.Host> hosts = Hosts.list(c);
        for (Hosts.Host h : hosts) all.submit(() -> ask(h));
        List<Answer> out = new ArrayList<>();
        for (int i = 0; i < hosts.size(); i++) {
            try {
                Future<Answer> f = all.take();
                Answer a = f.get();
                if (a == null) continue;
                out.add(a);
                if (first && a.on()) break;
            } catch (InterruptedException e) {
                break;
            } catch (java.util.concurrent.ExecutionException ignored) {
            }
        }
        return out;
    }

    // ---- 컴퓨터 → 폰 ----

    /** 그 컴퓨터에 새것이 있다는 신호가 왔다. FCM 이 준 스레드에서 끝까지 한다 (돌아가면 앱이 멈출 수 있다) */
    static void pull(Context c, String origin) {
        Hosts.Host h = Hosts.find(c, origin);
        if (h == null || !on(c)) return;
        try {
            ONE.submit(() -> {
                Answer a = ask(h);
                if (a != null) take(c, a);
            }).get();
        } catch (InterruptedException | java.util.concurrent.ExecutionException ignored) {
        }
    }

    /** 그 컴퓨터의 가장 최근 것을 폰 클립보드에 넣는다. 이미 넣은 것이면 두지 않는다 */
    private static void take(Context c, Answer a) {
        if (a.clip == null) return;
        String key = a.clip.optString("key");
        if (key.equals(Hosts.prefs(c).getString(KEY_LAST, null))) return;
        ClipData data;
        switch (a.clip.optString("kind")) {
            case "text":
                data = ClipData.newPlainText(LABEL, a.clip.optString("text"));
                break;
            case "image": {
                String type = a.clip.optString("type");
                File f = download(c, a.host, a.clip.optString("hash"), type);
                if (f == null) return;
                Uri uri = FileProvider.getUriForFile(c, c.getPackageName() + ".files", f);
                data = new ClipData(new ClipDescription(LABEL, new String[] {type}), new ClipData.Item(uri));
                break;
            }
            default:
                return;
        }
        ClipboardManager cm = c.getSystemService(ClipboardManager.class);
        if (cm == null) return;
        try {
            cm.setPrimaryClip(data);
        } catch (RuntimeException e) {
            // 한 번에 넘기기에 너무 크다
            return;
        }
        Hosts.prefs(c).edit().putString(KEY_LAST, key).apply();
    }

    /** 그림을 받아 둔다. 붙여 넣는 앱이 나중에 읽으므로 마지막 몇 개는 남긴다 */
    private static File download(Context c, Hosts.Host h, String hash, String type) {
        if (!hash.matches("[0-9a-f]{64}")) return null;
        File dir = new File(c.getCacheDir(), "clip");
        dir.mkdirs();
        File[] old = dir.listFiles();
        if (old != null) {
            java.util.Arrays.sort(old, (a, b) -> Long.compare(b.lastModified(), a.lastModified()));
            for (int i = 4; i < old.length; i++) old[i].delete();
        }
        String ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(type);
        File to = new File(dir, hash + "." + (ext == null ? "img" : ext));
        if (to.exists()) return to;
        File part = new File(dir, "part");
        HttpURLConnection con = null;
        try {
            con = open(clipUrl(h, "/" + hash) + "?token=" + Hosts.tokenOf(h.url));
            if (con.getResponseCode() != 200) return null;
            try (InputStream in = con.getInputStream()) {
                copy(in, part, AUTO_MAX);
            }
            return part.renameTo(to) ? to : null;
        } catch (IOException e) {
            return null;
        } finally {
            if (con != null) con.disconnect();
        }
    }

    private static HttpURLConnection open(String url) throws IOException {
        HttpURLConnection con = (HttpURLConnection) new URL(url).openConnection();
        con.setConnectTimeout(6000);
        con.setReadTimeout(60_000);
        con.setRequestProperty("X-Thuminal-Client", "android");
        return con;
    }

    /** 받은 크기. max 를 넘으면 그만둔다 */
    private static long copy(InputStream in, File to, long max) throws IOException {
        long size = 0;
        try (OutputStream out = new FileOutputStream(to)) {
            byte[] buf = new byte[64 * 1024];
            int n;
            while ((n = in.read(buf)) > 0) {
                size += n;
                if (size > max) throw new TooBig();
                out.write(buf, 0, n);
            }
        }
        return size;
    }

    private static final class TooBig extends IOException {}

    // ---- 앱을 열었을 때 ----

    /**
     * 앱이 초점을 얻었거나 그 안에서 복사했다. 폰에서 복사한 것이 더 새것이면 컴퓨터로 보내고, 아니면 컴퓨터 것을 받는다.
     * 내용은 보낼 때만 읽는다 (읽으면 안드로이드가 "클립보드에서 붙여넣음"을 띄운다)
     */
    static void meet(Activity a) {
        ClipboardManager cm = a.getSystemService(ClipboardManager.class);
        if (cm == null || !on(a)) return;
        ClipDescription d = cm.getPrimaryClipDescription();
        long at = d == null ? 0 : d.getTimestamp();
        boolean mine = d != null && !LABEL.contentEquals(d.getLabel() == null ? "" : d.getLabel()) && !secret(d)
                && (d.hasMimeType("text/*") || d.hasMimeType("image/*")) && at != Hosts.prefs(a).getLong(KEY_SEEN, 0);
        long now = System.currentTimeMillis();
        if (!mine && now - metAt < MEET_EVERY_MS) return;
        metAt = now;
        Context c = a.getApplicationContext();
        ONE.execute(() -> {
            Answer top = null;
            for (Answer x : askAll(c, false)) if (x.on() && (top == null || x.at > top.at)) top = x;
            if (top == null) return;
            if (!mine || at <= top.at) {
                take(c, top);
                return;
            }
            MAIN.post(() -> {
                if (!a.hasWindowFocus()) return;
                List<Uri> uris = new ArrayList<>();
                String text = read(a, uris);
                if (text == null && uris.isEmpty()) return;
                ONE.execute(() -> {
                    Sent s = send(c, text, uris, AUTO_MAX);
                    // 컴퓨터가 없어 못 보냈으면 다음에 다시 해 본다
                    if (s.host == null && s.again) return;
                    Hosts.prefs(c).edit().putLong(KEY_SEEN, at).apply();
                    if (s.host != null) toast(c, "폰에서 복사한 것을 PC에도 넣었어요");
                });
            });
        });
    }

    /** 비밀번호 관리자 등이 비밀로 표시한 것 */
    private static boolean secret(ClipDescription d) {
        // 안드로이드 13 부터 ClipDescription.EXTRA_IS_SENSITIVE 이고, 그 앞에도 앱들이 같은 이름으로 적는다
        return d.getExtras() != null && d.getExtras().getBoolean("android.content.extra.IS_SENSITIVE", false);
    }

    /** 지금 클립보드에 있는 것을 읽는다. 글이면 돌려주고, 그림 · 파일이면 uris 에 넣는다. 초점이 있는 화면에서만 읽힌다 */
    static String read(Activity a, List<Uri> uris) {
        ClipboardManager cm = a.getSystemService(ClipboardManager.class);
        ClipData data = cm == null ? null : cm.getPrimaryClip();
        if (data == null) return null;
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < data.getItemCount(); i++) {
            ClipData.Item item = data.getItemAt(i);
            if (item.getUri() != null && ContentResolver.SCHEME_CONTENT.equals(item.getUri().getScheme())) uris.add(item.getUri());
            else {
                CharSequence t = item.coerceToText(a);
                if (t != null && t.length() > 0) text.append(text.length() > 0 ? "\n" : "").append(t);
            }
        }
        return uris.isEmpty() && text.length() > 0 ? text.toString() : null;
    }

    // ---- 폰 → 컴퓨터 ----

    static final class Sent {
        /** 받은 컴퓨터. 보내지 못했으면 null */
        final Hosts.Host host;
        /** 보내지 못한 까닭 */
        final String error;
        /** 나중에 다시 하면 될 수 있다 */
        final boolean again;

        private Sent(Hosts.Host host, String error, boolean again) {
            this.host = host;
            this.error = error;
            this.again = again;
        }
    }

    /** 사용자가 고른 것을 보낸다. 끝나면 done 을 UI 스레드에서 부른다 */
    static void sendAsked(Context c, String text, List<Uri> uris, java.util.function.Consumer<Sent> done) {
        ONE.execute(() -> {
            Sent s = send(c, text, uris, MAX);
            MAIN.post(() -> done.accept(s));
        });
    }

    /** 글이나 파일들을 켜져 있는 컴퓨터 한 대에 준다 */
    private static Sent send(Context c, String text, List<Uri> uris, long max) {
        File dir = new File(c.getCacheDir(), "send");
        clear(dir);
        dir.mkdirs();
        try {
            byte[] body = text == null ? null : text.getBytes(StandardCharsets.UTF_8);
            JSONArray files = new JSONArray();
            long size = body == null ? 0 : body.length;
            if (body == null) {
                if (uris.size() > MAX_FILES) return new Sent(null, "한 번에 " + MAX_FILES + "개까지 보낼 수 있어요", false);
                // 크기를 알려 주지 않는 앱도 있고, 보내는 동안 앱이 닫힐 수도 있어 먼저 담는다
                for (int i = 0; i < uris.size(); i++) {
                    Uri u = uris.get(i);
                    long n;
                    try (InputStream in = c.getContentResolver().openInputStream(u)) {
                        if (in == null) throw new IOException();
                        n = copy(in, new File(dir, String.valueOf(i)), max - size);
                    }
                    size += n;
                    files.put(new JSONArray().put(nameOf(c, u)).put(n));
                }
            }
            List<Answer> found = askAll(c, true);
            Collections.reverse(found);
            if (found.isEmpty()) return new Sent(null, "연결되는 PC가 없어요. Tailscale과 PC가 켜져 있는지, PC의 thuminal이 최신 버전인지 확인해 주세요", true);
            if (!found.get(0).on()) return new Sent(null, "PC의 클립보드 공유가 꺼져 있거나 멈춰 있어요", true);
            Hosts.Host h = found.get(0).host;
            String query = "?token=" + Hosts.tokenOf(h.url) + "&name=" + Uri.encode(phoneName(c));
            if (body == null) query += "&files=" + Uri.encode(files.toString());
            HttpURLConnection con = open(clipUrl(h, "") + query);
            try {
                con.setRequestMethod("POST");
                con.setDoOutput(true);
                con.setFixedLengthStreamingMode(size);
                con.setRequestProperty("Content-Type", "application/octet-stream");
                String fcm = Hosts.prefs(c).getString(Hosts.KEY_FCM, null);
                if (fcm != null) con.setRequestProperty("X-Thuminal-Phone", fcm);
                try (OutputStream out = con.getOutputStream()) {
                    if (body != null) out.write(body);
                    byte[] buf = new byte[64 * 1024];
                    for (int i = 0; i < files.length(); i++) {
                        try (InputStream in = new FileInputStream(new File(dir, String.valueOf(i)))) {
                            int n;
                            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                        }
                    }
                }
                int code = con.getResponseCode();
                String reply = Hosts.read(code < 400 ? con.getInputStream() : con.getErrorStream());
                if (code != 200) return new Sent(null, reply.isEmpty() ? "PC가 받지 못했어요 (" + code + ")" : reply, false);
                Hosts.prefs(c).edit().putString(KEY_LAST, new JSONObject(reply).optString("key")).apply();
                return new Sent(h, null, false);
            } finally {
                con.disconnect();
            }
        } catch (TooBig e) {
            return new Sent(null, "너무 커서 보내지 못했어요 (" + max / 1024 / 1024 + "MB까지)", false);
        } catch (SecurityException e) {
            return new Sent(null, "그 앱이 파일을 읽게 해 주지 않았어요", false);
        } catch (IOException | JSONException e) {
            return new Sent(null, "보내는 중에 끊겼어요. 다시 시도해 주세요", true);
        } finally {
            clear(dir);
        }
    }

    private static void clear(File dir) {
        File[] files = dir.listFiles();
        if (files != null) for (File f : files) f.delete();
    }

    private static String phoneName(Context c) {
        String n = Settings.Global.getString(c.getContentResolver(), Settings.Global.DEVICE_NAME);
        return n == null || n.trim().isEmpty() ? Build.MODEL : n;
    }

    private static String nameOf(Context c, Uri u) {
        String name = null;
        try (Cursor q = c.getContentResolver().query(u, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (q != null && q.moveToFirst()) name = q.getString(0);
        } catch (RuntimeException ignored) {
        }
        if (name == null || name.isEmpty()) name = u.getLastPathSegment() == null ? "파일" : u.getLastPathSegment();
        if (name.lastIndexOf('.') <= 0) {
            String ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(c.getContentResolver().getType(u));
            if (ext != null) name += "." + ext;
        }
        return name;
    }

    static void toast(Context c, String text) {
        MAIN.post(() -> Toast.makeText(c, text, Toast.LENGTH_SHORT).show());
    }
}
