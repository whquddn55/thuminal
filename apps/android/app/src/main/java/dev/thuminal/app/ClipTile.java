package dev.thuminal.app;

import android.annotation.SuppressLint;
import android.app.PendingIntent;
import android.app.StatusBarManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.graphics.drawable.Icon;
import android.os.Build;
import android.service.quicksettings.Tile;
import android.service.quicksettings.TileService;

/** 빠른 설정의 [PC로 보내기]: 폰에 복사해 둔 것을 PC 로 보낸다. 읽으려면 화면이 있어야 해서 {@link SendActivity} 를 연다 */
public class ClipTile extends TileService {
    static final String NAME = "PC로 보내기";

    @Override
    public void onStartListening() {
        Tile t = getQsTile();
        if (t == null) return;
        // 켜고 끄는 것이 아니라 누르는 것이다
        t.setState(Tile.STATE_INACTIVE);
        t.updateTile();
    }

    @Override
    public void onClick() {
        if (isLocked()) unlockAndRun(this::send);
        else send();
    }

    @SuppressLint("StartActivityAndCollapseDeprecated")
    private void send() {
        Intent i = new Intent(this, SendActivity.class).setAction(SendActivity.ACTION_CLIPBOARD)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_MULTIPLE_TASK);
        if (Build.VERSION.SDK_INT >= 34) startActivityAndCollapse(PendingIntent.getActivity(this, 0, i, PendingIntent.FLAG_IMMUTABLE));
        else startActivityAndCollapse(i);
    }

    /** 빠른 설정에 넣을지 안드로이드가 묻는 창을 띄운다 (13 부터). 못 띄우면 넣는 방법을 알린다 */
    static void offer(Context c) {
        StatusBarManager m = Build.VERSION.SDK_INT >= 33 ? c.getSystemService(StatusBarManager.class) : null;
        if (m == null) {
            Clips.toast(c, "빠른 설정을 내려 편집에서 [" + NAME + "]를 끌어 놓아 주세요");
            return;
        }
        m.requestAddTileService(new ComponentName(c, ClipTile.class), NAME, Icon.createWithResource(c, R.drawable.ic_to_pc), c.getMainExecutor(), r -> {
            if (r == StatusBarManager.TILE_ADD_REQUEST_RESULT_TILE_ALREADY_ADDED) Clips.toast(c, "이미 빠른 설정에 있어요");
        });
    }
}
