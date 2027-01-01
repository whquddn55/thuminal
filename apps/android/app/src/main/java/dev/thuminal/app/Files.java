package dev.thuminal.app;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.content.res.AssetFileDescriptor;
import android.net.Uri;
import android.os.Environment;
import android.provider.MediaStore;
import android.webkit.MimeTypeMap;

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
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;

/**
 * 컴퓨터와 파일을 주고받는다 (데몬 쪽은 crates/thuminal-daemon/src/transfer/wire.rs). 옮기는 일은 {@link FilesService} 가 부른다.
 *
 * 파일들을 모두 이은 바이트 줄 하나를 옮기고, 끊기면 그 자리에서 잇는다. 받은 것은 다 받은 뒤에야 다운로드 폴더에 보인다.
 */
final class Files {
    /** 종량제(모바일 데이터)에서는 이보다 크면 묻고 받는다 */
    private static final long ASK_OVER = 200L * 1024 * 1024;
    private static final long SPARE = 200L * 1024 * 1024;
    private static final int MAX_FILES = 500;
    /** 이만큼 아무것도 옮기지 못하면 그만둔다 */
    private static final long GIVE_UP_MS = 5 * 60_000;
    /** 처음부터 닿지 않으면 꺼진 컴퓨터다 */
    private static final long NO_ANSWER_MS = 20_000;
    private static final long LOOK_EVERY_MS = 15_000;
    private static final Map<String, Long> LOOKED = new ConcurrentHashMap<>();

    private Files() {}

    /** 옮기는 일 하나. 알림의 [취소]가 stop 을 부른다 */
    static final class Task {
        final String id;
        volatile boolean stopped;
        private volatile HttpURLConnection live;
        volatile String title = "";
        volatile long size;
        volatile long done;
        /** 받은 파일이 하나면 그것 */
        Uri one;
        Runnable changed = () -> {};

        Task(String id) {
            this.id = id;
        }

        void stop() {
            stopped = true;
            HttpURLConnection c = live;
            // 막혀 있는 읽기 · 쓰기를 깨운다
            if (c != null) new Thread(c::disconnect).start();
        }

        private void moved(long done) {
            this.done = done;
            changed.run();
        }
    }

    /** 다시 해도 안 되는 실패. 글은 화면에 보인다 */
    static final class Failed extends Exception {
        Failed(String why) {
            super(why);
        }
    }

    static final class Stopped extends Exception {}

    static String newId() {
        byte[] b = new byte[12];
        new SecureRandom().nextBytes(b);
        StringBuilder s = new StringBuilder();
        for (byte x : b) s.append(String.format("%02x", x));
        return s.toString();
    }

    // ---- 기다리는 것 찾기 ----

    /** 모든 컴퓨터에 이 폰으로 보낸 것이 있는지 묻는다 (앱을 열 때) */
    static void lookAll(Context c) {
        Context app = c.getApplicationContext();
        for (Hosts.Host h : Hosts.list(c)) {
            Long at = LOOKED.get(h.url);
            if (at != null && System.currentTimeMillis() - at < LOOK_EVERY_MS) continue;
            LOOKED.put(h.url, System.currentTimeMillis());
            new Thread(() -> look(app, h)).start();
        }
    }

    /** 그 컴퓨터가 이 폰으로 보낸 것을 받기 시작한다. UI 스레드에서 부르지 않는다 */
    static void look(Context c, Hosts.Host h) {
        Hosts.Reply r = Hosts.request("GET", Hosts.originOf(h.url) + "/api/transfer", null);
        if (r.code != 200) return;
        try {
            JSONArray a = new JSONObject(r.body).getJSONArray("transfers");
            for (int i = 0; i < a.length(); i++) {
                JSONObject t = a.getJSONObject(i);
                String id = t.getString("id");
                if (FilesService.busy(id)) continue;
                long size = t.optLong("size");
                android.net.ConnectivityManager cm = c.getSystemService(android.net.ConnectivityManager.class);
                if (size > ASK_OVER && cm != null && cm.isActiveNetworkMetered()) FilesService.offer(c, h, id, title(t), size);
                else FilesService.take(c, h.url, id, title(t), size);
            }
        } catch (JSONException ignored) {
            // 옛 데몬은 이 주소를 몰라 웹 화면으로 답한다
        }
    }

    private static String title(JSONObject t) {
        JSONArray names = t.optJSONArray("names");
        String first = names == null || names.length() == 0 ? "파일" : names.optString(0);
        int tops = t.optInt("tops", 1);
        return tops > 1 ? first + " 외 " + (tops - 1) + "개" : first;
    }

    static String bytes(long n) {
        if (n >= 1L << 30) return String.format(Locale.ROOT, "%.1fGB", n / (double) (1L << 30));
        if (n >= 1L << 20) return String.format(Locale.ROOT, "%.1fMB", n / (double) (1L << 20));
        return n >= 1024 ? n / 1024 + "KB" : n + "B";
    }

    // ---- 통신 ----

    private static HttpURLConnection open(Task t, String method, String url) throws IOException {
        HttpURLConnection con = (HttpURLConnection) new URL(url).openConnection();
        con.setConnectTimeout(6000);
        con.setReadTimeout(30_000);
        con.setRequestMethod(method);
        con.setRequestProperty("X-Thuminal-Client", "android");
        t.live = con;
        return con;
    }

    private static String base(String url, Task t) {
        return Hosts.originOf(url) + "/api/transfer/" + t.id;
    }

    /** 상대가 끝낸 것이면 멈춘다. 아니면 상태를 준다 */
    private static JSONObject status(Hosts.Reply r) throws IOException, Failed, Stopped {
        if (r.code == 0) throw new IOException(r.body);
        if (r.code == 401) throw new Failed(Hosts.DENIED);
        if (r.code == 404) throw new Failed("그 컴퓨터에 없는 전송이에요");
        if (r.code != 200 && r.code != 409 && r.code != 410) throw new Failed(r.body.isEmpty() ? "컴퓨터가 받지 못했어요 (" + r.code + ")" : r.body);
        JSONObject s;
        try {
            s = new JSONObject(r.body);
        } catch (JSONException e) {
            throw new Failed("그 컴퓨터의 thuminal을 업데이트해 주세요");
        }
        if ("canceled".equals(s.optString("state"))) throw new Stopped();
        if ("failed".equals(s.optString("state"))) throw new Failed(s.optString("error", "파일을 옮기지 못했어요"));
        return s;
    }

    /** 끊겼다. 조금 쉬고, 너무 오래됐으면 그만둔다 */
    private static void rest(Task t, int tries, long since, long limit) throws Failed, Stopped {
        if (t.stopped) throw new Stopped();
        if (System.currentTimeMillis() - since > limit) throw new Failed("컴퓨터에 연결되지 않아요. Tailscale과 컴퓨터가 켜져 있는지 확인해 주세요");
        try {
            Thread.sleep(Math.min(1000L << Math.min(tries, 4), 10_000));
        } catch (InterruptedException e) {
            throw new Stopped();
        }
        if (t.stopped) throw new Stopped();
    }

    /** 이 폰에서 끝낸 것을 컴퓨터에 알린다 */
    static void tell(String url, Task t, String state, String error) {
        try {
            JSONObject o = new JSONObject().put("state", state).put("error", error == null ? JSONObject.NULL : error);
            for (int i = 0; i < 3; i++) {
                if (Hosts.request("POST", base(url, t) + "/state", o.toString()).code != 0) return;
                Thread.sleep(1000);
            }
        } catch (JSONException | InterruptedException ignored) {
        }
    }

    // ---- 폰 → 컴퓨터 ----

    private static final class Source {
        final Uri uri;
        /** 크기를 알려 주지 않는 것은 여기에 담아 둔다 */
        final File copy;
        final long size;

        Source(Uri uri, File copy, long size) {
            this.uri = uri;
            this.copy = copy;
            this.size = size;
        }

        InputStream open(Context c) throws IOException {
            InputStream in = copy != null ? new FileInputStream(copy) : c.getContentResolver().openInputStream(uri);
            if (in == null) throw new IOException();
            return in;
        }
    }

    static void send(Context c, String url, List<Uri> uris, Task t) throws Failed, Stopped {
        if (uris.isEmpty()) throw new Failed("보낼 파일이 없어요");
        if (uris.size() > MAX_FILES) throw new Failed("한 번에 " + MAX_FILES + "개까지 보낼 수 있어요");
        File dir = new File(c.getCacheDir(), "files-" + t.id);
        try {
            List<Source> from = new ArrayList<>();
            JSONArray entries = new JSONArray();
            Set<String> names = new HashSet<>();
            long size = 0;
            for (Uri u : uris) {
                String name = free(Clips.nameOf(c, u), names);
                Source s;
                try {
                    s = source(c, u, new File(dir, String.valueOf(from.size())), t);
                } catch (IOException | SecurityException e) {
                    throw new Failed("‘" + name + "’ 파일을 읽지 못했어요");
                }
                from.add(s);
                size += s.size;
                entries.put(new JSONObject().put("path", new JSONArray().put(name)).put("size", s.size));
                if (from.size() == 1) t.title = uris.size() > 1 ? name + " 외 " + (uris.size() - 1) + "개" : name;
            }
            t.size = size;
            t.moved(0);
            String offer = new JSONObject().put("id", t.id).put("name", Clips.phoneName(c)).put("entries", entries).toString();
            long since = System.currentTimeMillis();
            JSONObject s = null;
            for (int tries = 0; s == null; tries++) {
                try {
                    s = status(Hosts.request("POST", Hosts.originOf(url) + "/api/transfer", offer));
                } catch (IOException e) {
                    rest(t, tries, since, NO_ANSWER_MS);
                }
            }
            since = System.currentTimeMillis();
            for (int tries = 0; !"done".equals(s.optString("state")); ) {
                long at = s.optLong("done");
                try {
                    s = put(c, url, from, at, t);
                } catch (IOException e) {
                    if (t.done > at) {
                        since = System.currentTimeMillis();
                        tries = 0;
                    }
                    // 어디까지 갔는지는 컴퓨터가 안다
                    for (JSONObject known = null; known == null; ) {
                        rest(t, tries++, since, GIVE_UP_MS);
                        try {
                            known = s = status(Hosts.request("GET", base(url, t), null));
                        } catch (IOException ignored) {
                        }
                    }
                }
            }
            t.moved(size);
        } catch (JSONException e) {
            throw new Failed("파일 목록을 만들지 못했어요");
        } finally {
            remove(dir);
        }
    }

    private static Source source(Context c, Uri u, File copy, Task t) throws IOException, Stopped {
        try (AssetFileDescriptor d = c.getContentResolver().openAssetFileDescriptor(u, "r")) {
            if (d != null && d.getLength() >= 0) return new Source(u, null, d.getLength());
        }
        copy.getParentFile().mkdirs();
        long n = 0;
        try (InputStream in = c.getContentResolver().openInputStream(u); OutputStream out = new FileOutputStream(copy)) {
            if (in == null) throw new IOException();
            byte[] buf = new byte[64 * 1024];
            for (int k; (k = in.read(buf)) > 0; n += k) {
                if (t.stopped) throw new Stopped();
                out.write(buf, 0, k);
            }
        }
        return new Source(u, copy, n);
    }

    /** at 부터 끝까지 올린다 */
    private static JSONObject put(Context c, String url, List<Source> from, long at, Task t) throws IOException, Failed, Stopped {
        HttpURLConnection con = open(t, "PUT", base(url, t) + "/data?at=" + at);
        try {
            con.setDoOutput(true);
            con.setFixedLengthStreamingMode(t.size - at);
            con.setRequestProperty("Content-Type", "application/octet-stream");
            try (OutputStream out = con.getOutputStream()) {
                byte[] buf = new byte[64 * 1024];
                long start = 0;
                long done = at;
                for (Source s : from) {
                    long skip = Math.max(0, at - start);
                    start += s.size;
                    if (skip >= s.size) continue;
                    InputStream in;
                    try {
                        in = s.open(c);
                        skip(in, skip);
                    } catch (IOException | SecurityException e) {
                        throw new Failed("파일을 더 읽을 수 없어요. 다시 보내 주세요");
                    }
                    try (InputStream closing = in) {
                        for (long left = s.size - skip; left > 0; ) {
                            if (t.stopped) throw new Stopped();
                            int n = closing.read(buf, 0, (int) Math.min(buf.length, left));
                            if (n <= 0) throw new Failed("보내는 동안 파일이 바뀌었어요. 다시 보내 주세요");
                            out.write(buf, 0, n);
                            left -= n;
                            done += n;
                            t.moved(done);
                        }
                    }
                }
            }
            return status(reply(con));
        } finally {
            con.disconnect();
        }
    }

    private static Hosts.Reply reply(HttpURLConnection con) throws IOException {
        int code = con.getResponseCode();
        return new Hosts.Reply(code, Hosts.read(code < 400 ? con.getInputStream() : con.getErrorStream()));
    }

    private static void skip(InputStream in, long n) throws IOException {
        byte[] buf = null;
        while (n > 0) {
            long k = in.skip(n);
            if (k <= 0) {
                if (buf == null) buf = new byte[64 * 1024];
                k = in.read(buf, 0, (int) Math.min(buf.length, n));
                if (k <= 0) throw new IOException();
            }
            n -= k;
        }
    }

    private static void remove(File dir) {
        File[] files = dir.listFiles();
        if (files != null) for (File f : files) f.delete();
        dir.delete();
    }

    /** 아직 쓰지 않은 이름. 있으면 `이름 (1).jpg` */
    private static String free(String name, Set<String> taken) {
        int dot = name.lastIndexOf('.') > 0 ? name.lastIndexOf('.') : name.length();
        String n = name;
        for (int i = 1; !taken.add(n.toLowerCase(Locale.ROOT)); i++) n = name.substring(0, dot) + " (" + i + ")" + name.substring(dot);
        return n;
    }

    // ---- 컴퓨터 → 폰 ----

    /** 받은 파일 하나 */
    private static final class Target {
        final String folder;
        final String name;
        final long size;
        Uri uri;

        Target(String folder, String name, long size) {
            this.folder = folder;
            this.name = name;
            this.size = size;
        }
    }

    static void take(Context c, String url, Task t) throws Failed, Stopped {
        ContentResolver cr = c.getContentResolver();
        List<Target> to = new ArrayList<>();
        boolean kept = false;
        try {
            long since = System.currentTimeMillis();
            JSONObject s = null;
            for (int tries = 0; s == null; tries++) {
                try {
                    s = status(Hosts.request("GET", base(url, t), null));
                } catch (IOException e) {
                    rest(t, tries, since, NO_ANSWER_MS);
                }
            }
            // 다른 길로 이미 받았다
            if ("done".equals(s.optString("state"))) throw new Stopped();
            long size = 0;
            JSONArray entries = s.getJSONArray("entries");
            for (int i = 0; i < entries.length(); i++) {
                JSONObject e = entries.getJSONObject(i);
                // 폴더는 그 안의 파일을 넣을 때 생긴다
                if (e.isNull("size")) continue;
                JSONArray path = e.getJSONArray("path");
                StringBuilder folder = new StringBuilder(Environment.DIRECTORY_DOWNLOADS);
                for (int k = 0; k < path.length() - 1; k++) folder.append('/').append(clean(path.getString(k)));
                to.add(new Target(folder.toString(), clean(path.getString(path.length() - 1)), e.getLong("size")));
                size += e.getLong("size");
            }
            t.size = size;
            if (Environment.getExternalStorageDirectory().getUsableSpace() < size + SPARE) throw new Failed("폰에 공간이 모자라요 (필요 " + bytes(size) + ")");
            since = System.currentTimeMillis();
            Writer w = new Writer(cr, to, t);
            try {
                for (int tries = 0; w.done < size || !w.open; ) {
                    long at = w.done;
                    try {
                        get(url, w, t);
                    } catch (IOException e) {
                        if (w.done > at) {
                            since = System.currentTimeMillis();
                            tries = 0;
                        }
                        rest(t, tries++, since, GIVE_UP_MS);
                    }
                }
            } finally {
                w.close();
            }
            // 다 받은 뒤에 한꺼번에 보인다
            for (Target x : to) {
                ContentValues v = new ContentValues();
                v.put(MediaStore.MediaColumns.IS_PENDING, 0);
                cr.update(x.uri, v, null, null);
            }
            kept = true;
            if (to.size() == 1) t.one = to.get(0).uri;
        } catch (JSONException e) {
            throw new Failed("파일 목록을 읽지 못했어요");
        } finally {
            if (!kept) for (Target x : to) if (x.uri != null) cr.delete(x.uri, null, null);
        }
    }

    private static void get(String url, Writer w, Task t) throws IOException, Failed, Stopped {
        HttpURLConnection con = open(t, "GET", base(url, t) + "/data");
        try {
            con.setRequestProperty("Range", "bytes=" + w.done + "-");
            if (con.getResponseCode() != 206) {
                status(reply(con));
                throw new IOException();
            }
            try (InputStream in = con.getInputStream()) {
                byte[] buf = new byte[64 * 1024];
                w.skipEmpty();
                for (int n; w.done < t.size; ) {
                    if (t.stopped) throw new Stopped();
                    n = in.read(buf);
                    if (n <= 0) throw new IOException();
                    w.write(buf, n);
                    t.moved(w.done);
                }
            }
        } finally {
            con.disconnect();
        }
    }

    /** 온 것을 파일마다 나눠 쓴다. 폰에 쓰지 못한 것은 다시 해도 안 되므로 {@link Failed} 다 */
    private static final class Writer {
        private final ContentResolver cr;
        private final List<Target> to;
        private int i;
        private long at;
        private OutputStream out;
        long done;
        /** 내용이 없는 파일까지 만들었다 */
        boolean open;

        Writer(ContentResolver cr, List<Target> to, Task t) {
            this.cr = cr;
            this.to = to;
        }

        private void start() throws Failed {
            Target x = to.get(i);
            ContentValues v = new ContentValues();
            v.put(MediaStore.MediaColumns.DISPLAY_NAME, x.name);
            v.put(MediaStore.MediaColumns.RELATIVE_PATH, x.folder);
            v.put(MediaStore.MediaColumns.IS_PENDING, 1);
            String ext = x.name.lastIndexOf('.') < 0 ? "" : x.name.substring(x.name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
            String type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
            v.put(MediaStore.MediaColumns.MIME_TYPE, type == null ? "application/octet-stream" : type);
            try {
                x.uri = cr.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, v);
                out = x.uri == null ? null : cr.openOutputStream(x.uri);
            } catch (IOException | RuntimeException e) {
                out = null;
            }
            if (out == null) throw new Failed("‘" + x.name + "’ 파일을 폰에 만들지 못했어요");
            at = 0;
        }

        private void finish() throws Failed {
            try {
                out.close();
            } catch (IOException e) {
                throw new Failed("폰에 저장하지 못했어요");
            } finally {
                out = null;
            }
            i++;
        }

        void skipEmpty() throws Failed {
            while (out == null && i < to.size() && to.get(i).size == 0) {
                start();
                finish();
            }
            open = true;
        }

        void write(byte[] buf, int n) throws Failed {
            for (int from = 0; from < n; ) {
                skipEmpty();
                if (i >= to.size()) throw new Failed("정한 크기보다 많이 왔어요");
                if (out == null) start();
                int k = (int) Math.min(n - from, to.get(i).size - at);
                try {
                    out.write(buf, from, k);
                } catch (IOException e) {
                    throw new Failed("폰에 저장하지 못했어요. 남은 공간을 확인해 주세요");
                }
                from += k;
                at += k;
                done += k;
                if (at == to.get(i).size) finish();
            }
            skipEmpty();
        }

        void close() {
            try {
                if (out != null) out.close();
            } catch (IOException ignored) {
            }
        }
    }

    /** 컴퓨터가 준 이름을 폰에서 쓸 수 있게 고친다. 폴더 밖으로 나가는 이름이 되지 못한다 */
    static String clean(String name) {
        // 글 방향을 바꾸는 글자는 확장자를 속일 수 있어 뺀다
        String n = name.replaceAll("[\\\\/:*?\"<>|\\p{Cntrl}]", "_").replaceAll("[\\u200e\\u200f\\u202a-\\u202e\\u2066-\\u2069]", "").trim();
        n = n.replaceAll("^\\.+", "_");
        return n.isEmpty() ? "파일" : n;
    }
}
