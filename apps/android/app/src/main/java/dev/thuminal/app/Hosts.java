package dev.thuminal.app;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.Uri;

import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/**
 * 컴퓨터 목록 (SharedPreferences) 과 데몬 HTTP 요청 (요약 · 알림 등록).
 *
 * 컴퓨터 하나는 이름과 접속 주소(`http://100.x.y.z:6780`)다. 같은 컴퓨터는 origin(주소 · 포트)으로 가른다. 같은 Tailscale 계정이면
 * 주소만 있으면 되고, 예전에 등록한 주소에는 `#token=…` 이 붙어 있다. 한 대만 넣으면 나머지는 그 컴퓨터가 알려 준다 ({@link #syncPeers}).
 */
final class Hosts {
    static final String PREFS = "thuminal";
    /** 예전 판이 남긴 주소 하나 (처음 켤 때 목록으로 옮긴다) */
    private static final String KEY_URL = "url";
    /** 컴퓨터 목록: [{"name": …, "url": …}] */
    private static final String KEY_HOSTS = "hosts";
    /** 컴퓨터마다 마지막으로 맡긴 FCM 토큰: "push:<origin>" */
    private static final String KEY_PUSHED = "push:";
    /** 이 폰의 FCM 토큰. 클립보드를 보낼 때 어느 폰인지 알린다 */
    static final String KEY_FCM = "fcm";
    /** 사용자가 지운 컴퓨터 주소들 */
    private static final String KEY_REMOVED = "removed";
    /** 컴퓨터마다 `/api/peers` 를 마지막으로 물은 때. 첫 화면은 5초마다 요약을 받지만 이것은 드물게 묻는다 */
    private static final Map<String, Long> PEERS_AT = new HashMap<>();
    private static final long PEERS_EVERY_MS = 60_000;
    private static final Pattern TOKEN = Pattern.compile("token=([0-9a-f]+)");

    static final class Host {
        final String name;
        final String url;

        Host(String name, String url) {
            this.name = name;
            this.url = url;
        }
    }

    private Hosts() {}

    static SharedPreferences prefs(Context c) {
        return c.getSharedPreferences(PREFS, Context.MODE_PRIVATE);
    }

    static List<Host> list(Context c) {
        List<Host> out = new ArrayList<>();
        try {
            JSONArray a = new JSONArray(prefs(c).getString(KEY_HOSTS, "[]"));
            for (int i = 0; i < a.length(); i++) {
                JSONObject o = a.getJSONObject(i);
                out.add(new Host(o.optString("name"), o.optString("url")));
            }
        } catch (JSONException ignored) {
        }
        return out;
    }

    static JSONArray json(Context c) {
        JSONArray a = new JSONArray();
        try {
            for (Host h : list(c)) a.put(new JSONObject().put("name", h.name).put("url", h.url).put("origin", originOf(h.url)));
        } catch (JSONException ignored) {
        }
        return a;
    }

    private static void save(Context c, List<Host> hosts) {
        JSONArray a = new JSONArray();
        try {
            for (Host h : hosts) a.put(new JSONObject().put("name", h.name).put("url", h.url));
        } catch (JSONException ignored) {
        }
        prefs(c).edit().putString(KEY_HOSTS, a.toString()).apply();
    }

    /** 예전 판의 주소 하나를 목록으로 옮긴다 */
    static void migrate(Context c) {
        String old = prefs(c).getString(KEY_URL, null);
        if (old == null) return;
        List<Host> hosts = list(c);
        if (indexOf(hosts, old) < 0) hosts.add(new Host(defaultName(old), old));
        save(c, hosts);
        prefs(c).edit().remove(KEY_URL).apply();
    }

    /** 같은 컴퓨터(주소 · 포트가 같은)의 자리 */
    static int indexOf(List<Host> hosts, String url) {
        String origin = originOf(url);
        for (int i = 0; i < hosts.size(); i++) {
            if (origin != null && origin.equals(originOf(hosts.get(i).url))) return i;
        }
        return -1;
    }

    static Host find(Context c, String origin) {
        for (Host h : list(c)) if (origin != null && origin.equals(originOf(h.url))) return h;
        return null;
    }

    /** 목록에 넣는다. 같은 컴퓨터가 있으면 이름 · 주소를 바꾼다 */
    static void put(Context c, String name, String url) {
        List<Host> hosts = list(c);
        int i = indexOf(hosts, url);
        Host h = new Host(name, url);
        if (i >= 0) hosts.set(i, h);
        else hosts.add(h);
        save(c, hosts);
        setRemoved(c, originOf(url), false);
    }

    static void remove(Context c, String url) {
        List<Host> hosts = list(c);
        int i = indexOf(hosts, url);
        if (i >= 0) hosts.remove(i);
        save(c, hosts);
        setRemoved(c, originOf(url), true);
        prefs(c).edit().remove(KEY_PUSHED + originOf(url)).apply();
    }

    static String defaultName(String url) {
        try {
            String h = Uri.parse(url).getHost();
            return h == null ? "컴퓨터" : h;
        } catch (Exception e) {
            return "컴퓨터";
        }
    }

    /** http(s) 주소만 받는다. 끝의 공백·줄바꿈은 지운다 */
    static String normalize(String text) {
        if (text == null) return null;
        String t = text.trim();
        if (t.startsWith("http://") || t.startsWith("https://")) return t;
        return null;
    }

    static String originOf(String url) {
        try {
            Uri u = Uri.parse(url);
            return u.getScheme() + "://" + u.getAuthority();
        } catch (Exception e) {
            return null;
        }
    }

    static String tokenOf(String url) {
        Matcher m = TOKEN.matcher(url == null ? "" : url);
        return m.find() ? m.group(1) : "";
    }

    /** 세션을 바로 여는 주소 (웹 화면이 `open=` 을 읽는다) */
    static String openUrl(String url, long session, boolean many) {
        StringBuilder u = new StringBuilder(url);
        if (session > 0) u.append(u.indexOf("#") < 0 ? "#" : "&").append("open=").append(session);
        // 컴퓨터가 여럿이면 웹 화면의 맨 처음에서 뒤로 가기가 첫 화면으로 나온다
        if (many) u.append(u.indexOf("#") < 0 ? "#" : "&").append("list=1");
        return u.toString();
    }

    // ---- 데몬 HTTP (UI 스레드에서 부르지 않는다) ----

    static final class Reply {
        final int code;
        final String body;

        Reply(int code, String body) {
            this.code = code;
            this.body = body;
        }
    }

    static Reply request(String method, String url, String body) {
        HttpURLConnection c = null;
        try {
            c = (HttpURLConnection) new URL(url).openConnection();
            c.setConnectTimeout(4000);
            c.setReadTimeout(6000);
            c.setRequestMethod(method);
            // 우리 앱이 보낸 요청이라는 표시. 같은 Tailscale 계정이면 데몬이 이것만 보고 토큰 없이 받는다
            c.setRequestProperty("X-Thuminal-Client", "android");
            if (body != null) {
                c.setDoOutput(true);
                c.setRequestProperty("Content-Type", "application/json");
                try (OutputStream o = c.getOutputStream()) {
                    o.write(body.getBytes(StandardCharsets.UTF_8));
                }
            }
            int code = c.getResponseCode();
            InputStream in = code < 400 ? c.getInputStream() : c.getErrorStream();
            return new Reply(code, read(in));
        } catch (Exception e) {
            return new Reply(0, String.valueOf(e.getMessage()));
        } finally {
            if (c != null) c.disconnect();
        }
    }

    static String read(InputStream in) throws java.io.IOException {
        if (in == null) return "";
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        byte[] buf = new byte[8192];
        int n;
        while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
        in.close();
        return out.toString("UTF-8");
    }

    /** 데몬이 401 로 거절했을 때 보일 글 */
    static final String DENIED = "그 컴퓨터가 이 폰을 확인하지 못했어요. 두 기기가 같은 Tailscale 계정으로 로그인돼 있고, 그 컴퓨터의 thuminal이 최신 버전인지 확인해 주세요";

    /**
     * 같은 계정의 다른 컴퓨터들을 그 컴퓨터에게 물어(`/api/peers`) 목록에 넣는다. 한 대만 등록하면 나머지가 저절로 들어온다.
     * 사용자가 지운 컴퓨터는 넣지 않는다. 새로 넣은 것이 있으면 true. 옛 데몬은 이 주소를 몰라 웹 화면 파일로 답하므로 JSON 이 아니면 넘어간다
     */
    static boolean syncPeers(Context c, String url) {
        String from = originOf(url);
        long now = System.currentTimeMillis();
        synchronized (PEERS_AT) {
            Long at = PEERS_AT.get(from);
            if (at != null && now - at < PEERS_EVERY_MS) return false;
            PEERS_AT.put(from, now);
        }
        Reply r = request("GET", from + "/api/peers?token=" + tokenOf(url), null);
        if (r.code != 200) return false;
        boolean added = false;
        try {
            JSONArray a = new JSONObject(r.body).getJSONArray("hosts");
            for (int i = 0; i < a.length(); i++) {
                JSONObject o = a.getJSONObject(i);
                String peer = "http://" + o.optString("address");
                if (!"ready".equals(o.optString("state")) || o.optString("address").isEmpty()) continue;
                synchronized (Hosts.class) {
                    if (find(c, peer) != null || removed(c).contains(peer)) continue;
                    put(c, o.optString("name", defaultName(peer)), peer);
                }
                added = true;
            }
        } catch (JSONException ignored) {
        }
        return added;
    }

    /** 사용자가 지운 컴퓨터들 (주소). 저절로 다시 넣지 않는다 */
    private static Set<String> removed(Context c) {
        return prefs(c).getStringSet(KEY_REMOVED, new HashSet<>());
    }

    private static void setRemoved(Context c, String origin, boolean on) {
        if (origin == null) return;
        Set<String> s = new HashSet<>(removed(c));
        if (on ? s.add(origin) : s.remove(origin)) prefs(c).edit().putStringSet(KEY_REMOVED, s).apply();
    }

    /** 모든 세션 요약 (`/api/summary`) */
    static Reply summary(String url) {
        return request("GET", originOf(url) + "/api/summary?token=" + tokenOf(url), null);
    }

    /** 세션들을 읽은 것으로 한다 (`/api/seen`). ids 는 세션 번호 JSON 배열 */
    static void seen(String url, String ids) {
        request("POST", originOf(url) + "/api/seen?token=" + tokenOf(url), "{\"sessions\":" + ids + "}");
    }

    /** 요약에 든 컴퓨터 이름 (그 컴퓨터의 기본 워크스페이스 이름). 옛 데몬이거나 못 읽으면 null */
    static String nameIn(Reply r) {
        if (r.code != 200) return null;
        try {
            String n = new JSONObject(r.body).optString("name", "").trim();
            return n.isEmpty() ? null : n;
        } catch (JSONException e) {
            return null;
        }
    }

    /** 그 컴퓨터가 정한 이름이 목록 이름과 다르면 맞춘다 */
    static void syncName(Context c, String url, Reply r) {
        String name = nameIn(r);
        Host h = find(c, originOf(url));
        if (name != null && h != null && !name.equals(h.name)) put(c, name, h.url);
    }

    /**
     * 그 컴퓨터 이름을 바꾼다 (`/api/name`). 그 컴퓨터와 거기 붙은 모든 화면에 같이 바뀐다.
     * 옛 데몬은 이 요청을 몰라 이 폰 목록에서만 바꾼다. 실패하면 화면에 보일 글
     */
    static String rename(Context c, String url, String name) {
        String body;
        try {
            body = new JSONObject().put("name", name).toString();
        } catch (JSONException e) {
            return "이름을 보내지 못했어요";
        }
        Reply r = request("POST", originOf(url) + "/api/name?token=" + tokenOf(url), body);
        if (r.code == 0) return "그 컴퓨터에 연결되지 않아 이름을 바꾸지 못했어요";
        if (r.code == 401) return DENIED;
        if (r.code == 400) return r.body;
        String got = null;
        if (r.code == 200) {
            try {
                got = new JSONObject(r.body).optString("name", null);
            } catch (JSONException ignored) {
            }
        }
        Host h = find(c, originOf(url));
        if (h != null) put(c, got == null || got.isEmpty() ? name : got, h.url);
        return null;
    }

    /** 이 컴퓨터에 FCM 토큰을 맡긴다. 같은 토큰을 이미 맡겼으면 건너뛴다 (force 면 다시) */
    static void registerPush(Context c, String url, String fcm, boolean force) {
        String origin = originOf(url);
        if (fcm == null || origin == null) return;
        String key = KEY_PUSHED + origin;
        // 클립보드 신호를 받을지도 함께 맡긴다. 그것을 모르는 옛 데몬이면 다르게 적어 두어 다음에 다시 맡긴다
        // 파일 신호도 마찬가지다. 적어 두는 글이 바뀌므로 새 앱은 한 번 다시 맡긴다
        boolean clip = Clips.on(c);
        String told = fcm + "|" + clip + "|files";
        if (!force && told.equals(prefs(c).getString(key, null))) return;
        String body;
        try {
            body = new JSONObject().put("fcm", fcm).put("host", origin).put("on", true).put("clip", clip).put("files", true).toString();
        } catch (JSONException e) {
            return;
        }
        Reply r = request("POST", origin + "/api/push?token=" + tokenOf(url), body);
        if (r.code != 200) return;
        boolean known = false;
        try {
            known = new JSONObject(r.body).has("files");
        } catch (JSONException ignored) {
        }
        prefs(c).edit().putString(key, known ? told : fcm).apply();
    }

    static void registerAll(Context c, String fcm, boolean force) {
        for (Host h : list(c)) registerPush(c, h.url, fcm, force);
    }
}
