package dev.thuminal.app;

import android.app.ForegroundServiceStartNotAllowedException;
import android.app.Notification;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.SystemClock;

import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/** 파일을 옮기는 동안 앱이 멈추지 않게 지키고 진행을 알림에 보인다. 옮기는 일은 {@link Files} 가 차례대로 한다 */
public class FilesService extends Service {
    private static final String SEND = "send";
    private static final String TAKE = "take";
    private static final String STOP = "stop";
    private static final String URL = "url";
    private static final String ID = "id";
    private static final String TITLE = "title";
    private static final String SIZE = "size";
    private static final int MOVING = 7001;
    private static final long REPORT_MS = 500;
    /** 기다리거나 옮기는 것들 */
    private static final Map<String, Files.Task> TASKS = new ConcurrentHashMap<>();

    private final ExecutorService one = Executors.newSingleThreadExecutor();
    private final Handler main = new Handler(Looper.getMainLooper());
    private long reported;

    static boolean busy(String id) {
        return TASKS.containsKey(id);
    }

    /** 고른 파일들을 그 컴퓨터로 보낸다. 화면이 떠 있을 때만 부른다 */
    static void send(Context c, String url, List<Uri> uris) {
        if (uris.isEmpty()) return;
        Intent i = new Intent(c, FilesService.class).setAction(SEND).putExtra(URL, url).putExtra(ID, Files.newId());
        // 고른 화면이 닫혀도 파일을 읽을 수 있게 허락을 서비스에 넘긴다
        ClipData clip = ClipData.newRawUri(null, uris.get(0));
        for (Uri u : uris.subList(1, uris.size())) clip.addItem(new ClipData.Item(u));
        i.setClipData(clip);
        i.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        try {
            c.startForegroundService(i);
            Clips.toast(c, "컴퓨터로 보내고 있어요");
        } catch (RuntimeException e) {
            // 파일이 너무 많아 한 번에 넘기지 못했거나, 그 앱이 읽게 해 주지 않았다
            Clips.toast(c, "파일을 보내지 못했어요. 나눠서 보내 주세요");
        }
    }

    static void take(Context c, String url, String id) {
        take(c, url, id, "파일", 0);
    }

    static void take(Context c, String url, String id, String title, long size) {
        if (busy(id)) return;
        try {
            c.startForegroundService(takeIntent(c, url, id, title, size));
        } catch (RuntimeException e) {
            // 뒤에서 서비스를 시작하지 못하게 막혔다. 누르면 받게 알린다
            if (Build.VERSION.SDK_INT < 31 || !(e instanceof ForegroundServiceStartNotAllowedException)) throw e;
            Hosts.Host h = Hosts.find(c, Hosts.originOf(url));
            if (h != null) offer(c, h, id, title, size);
        }
    }

    private static Intent takeIntent(Context c, String url, String id, String title, long size) {
        return new Intent(c, FilesService.class).setAction(TAKE).putExtra(URL, url).putExtra(ID, id).putExtra(TITLE, title).putExtra(SIZE, size);
    }

    /** 받을지 묻는 알림 */
    static void offer(Context c, Hosts.Host h, String id, String title, long size) {
        PendingIntent get = PendingIntent.getForegroundService(c, id.hashCode(), takeIntent(c, h.url, id, title, size), PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        show(c, id, new Notification.Builder(c, PushService.CHANNEL_FILES)
                .setContentTitle(title)
                .setContentText(h.name + "에서 보냈어요 · " + Files.bytes(size) + " · 눌러서 받기")
                .setContentIntent(get)
                .addAction(new Notification.Action.Builder(null, "받기", get).build()));
    }

    private static void show(Context c, String id, Notification.Builder b) {
        PushService.channels(c);
        NotificationManager nm = c.getSystemService(NotificationManager.class);
        if (nm != null) nm.notify(id, 0, b.setSmallIcon(R.drawable.ic_notify).setColor(c.getColor(R.color.accent)).setAutoCancel(true).build());
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public int onStartCommand(Intent i, int flags, int startId) {
        String id = i == null ? null : i.getStringExtra(ID);
        Files.Task was = id == null ? null : TASKS.get(id);
        if (i != null && STOP.equals(i.getAction())) {
            if (was != null) was.stop();
            if (TASKS.isEmpty()) stopSelf(startId);
            return START_NOT_STICKY;
        }
        // startForegroundService 로 불렸으면 곧바로 알림을 보여야 한다
        boolean shown = foreground(was);
        if (id == null || was != null || !shown) {
            if (TASKS.isEmpty()) stopSelf(startId);
            return START_NOT_STICKY;
        }
        String url = i.getStringExtra(URL);
        boolean sending = SEND.equals(i.getAction());
        Files.Task t = new Files.Task(id);
        t.title = sending ? "파일" : String.valueOf(i.getStringExtra(TITLE));
        t.size = i.getLongExtra(SIZE, 0);
        t.changed = () -> progress(t, sending);
        TASKS.put(id, t);
        List<Uri> uris = new ArrayList<>();
        ClipData clip = i.getClipData();
        if (sending && clip != null) for (int k = 0; k < clip.getItemCount(); k++) uris.add(clip.getItemAt(k).getUri());
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) nm.cancel(id, 0);
        one.execute(() -> {
            run(url, uris, sending, t);
            main.post(() -> {
                TASKS.remove(id);
                if (TASKS.isEmpty()) stopSelf();
            });
        });
        // 앱이 죽으면 받던 것은 처음부터 다시 받고, 보내던 것은 파일을 읽을 허락이 사라져 이을 수 없다
        return sending ? START_NOT_STICKY : START_REDELIVER_INTENT;
    }

    private boolean foreground(Files.Task t) {
        PushService.channels(this);
        try {
            startForeground(MOVING, notification(t, true), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
            return true;
        } catch (RuntimeException e) {
            // 안드로이드 15 는 하루에 여섯 시간까지만 뒤에서 옮기게 한다
            return false;
        }
    }

    private void run(String url, List<Uri> uris, boolean sending, Files.Task t) {
        Hosts.Host h = Hosts.find(this, Hosts.originOf(url));
        String computer = h == null ? "컴퓨터" : h.name;
        Notification.Builder b = new Notification.Builder(this, PushService.CHANNEL_FILES);
        try {
            if (t.stopped) throw new Files.Stopped();
            if (sending) Files.send(this, url, uris, t);
            else Files.take(this, url, t);
            if (!sending) Files.tell(url, t, "done", null);
            b.setContentTitle(t.title).setContentText(sending ? computer + "로 보냈어요 · " + Files.bytes(t.size) : computer + "에서 받아 다운로드에 저장했어요 · " + Files.bytes(t.size));
            if (!sending) b.setContentIntent(opener(t));
        } catch (Files.Stopped e) {
            // 이 폰에서 취소했으면 컴퓨터도 알아야 한다
            if (t.stopped) Files.tell(url, t, "canceled", null);
            return;
        } catch (Files.Failed e) {
            Files.tell(url, t, "failed", e.getMessage());
            b.setContentTitle((sending ? "보내지 못했어요: " : "받지 못했어요: ") + t.title).setContentText(e.getMessage()).setStyle(new Notification.BigTextStyle().bigText(e.getMessage()));
        }
        show(this, t.id, b);
    }

    /** 받은 것을 연다. 여러 개면 다운로드 폴더 */
    private PendingIntent opener(Files.Task t) {
        Intent i;
        if (t.one != null) i = new Intent(Intent.ACTION_VIEW).setDataAndType(t.one, getContentResolver().getType(t.one)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        else i = new Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS);
        return PendingIntent.getActivity(this, t.id.hashCode(), i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
    }

    private void progress(Files.Task t, boolean sending) {
        long now = SystemClock.elapsedRealtime();
        if (now - reported < REPORT_MS) return;
        reported = now;
        NotificationManager nm = getSystemService(NotificationManager.class);
        if (nm != null) nm.notify(MOVING, notification(t, sending));
    }

    private Notification notification(Files.Task t, boolean sending) {
        Notification.Builder b = new Notification.Builder(this, PushService.CHANNEL_MOVING)
                .setSmallIcon(R.drawable.ic_notify)
                .setColor(getColor(R.color.accent))
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentTitle(t == null ? "파일을 준비하고 있어요" : t.title);
        if (t == null) return b.setProgress(0, 0, true).build();
        int waiting = TASKS.size() - 1;
        b.setContentText((sending ? "보내는 중 · " : "받는 중 · ") + Files.bytes(t.done) + " / " + Files.bytes(t.size) + (waiting > 0 ? " · " + waiting + "개 더 기다림" : ""));
        b.setProgress(1000, t.size > 0 ? (int) (t.done * 1000 / t.size) : 0, t.size == 0);
        Intent stop = new Intent(this, FilesService.class).setAction(STOP).putExtra(ID, t.id);
        PendingIntent pi = PendingIntent.getService(this, t.id.hashCode(), stop, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE);
        return b.addAction(new Notification.Action.Builder(null, "취소", pi).build()).build();
    }

    /** 안드로이드 15: 뒤에서 옮길 수 있는 시간을 다 썼다. 멈추지 않으면 앱이 죽는다 */
    @Override
    public void onTimeout(int startId, int fgsType) {
        for (Files.Task t : TASKS.values()) t.stop();
        stopSelf();
    }

    @Override
    public void onDestroy() {
        one.shutdown();
        super.onDestroy();
    }
}
