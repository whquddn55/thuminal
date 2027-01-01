package dev.thuminal.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ContentResolver;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

import java.util.ArrayList;
import java.util.List;

/** 다른 앱의 공유 → [PC로 파일 보내기]. 컴퓨터가 여럿이면 고르게 하고 {@link FilesService} 에 맡긴다 */
public class SendFilesActivity extends Activity {
    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        List<Uri> uris = new ArrayList<>();
        Intent i = getIntent();
        if (Intent.ACTION_SEND_MULTIPLE.equals(i.getAction())) {
            ArrayList<Uri> many = i.getParcelableArrayListExtra(Intent.EXTRA_STREAM);
            if (many != null) for (Uri u : many) add(uris, u);
        } else {
            add(uris, i.getParcelableExtra(Intent.EXTRA_STREAM));
        }
        List<Hosts.Host> hosts = Hosts.list(this);
        if (uris.isEmpty() || hosts.isEmpty()) {
            Clips.toast(this, uris.isEmpty() ? "보낼 파일이 없어요" : "먼저 thuminal 앱에서 컴퓨터를 추가해 주세요");
            finish();
            return;
        }
        if (hosts.size() == 1) {
            FilesService.send(this, hosts.get(0).url, uris);
            finish();
            return;
        }
        String[] names = new String[hosts.size()];
        for (int k = 0; k < names.length; k++) names[k] = hosts.get(k).name;
        new AlertDialog.Builder(this)
                .setTitle(uris.size() > 1 ? "파일 " + uris.size() + "개를 어디로 보낼까요?" : "어느 컴퓨터로 보낼까요?")
                .setItems(names, (d, k) -> FilesService.send(this, hosts.get(k).url, uris))
                .setOnDismissListener(d -> finish())
                .show();
    }

    /** 다른 앱이 준 주소다. 이 앱 안의 파일을 가리키는 것은 받지 않는다 */
    private void add(List<Uri> uris, Uri u) {
        if (u == null || !ContentResolver.SCHEME_CONTENT.equals(u.getScheme())) return;
        if (u.getAuthority() == null || u.getAuthority().endsWith(getPackageName() + ".files")) return;
        uris.add(u);
    }
}
