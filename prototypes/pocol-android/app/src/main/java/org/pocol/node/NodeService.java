package org.pocol.node;
import android.app.*;
import android.content.*;
import android.os.*;
import java.io.*;
import java.nio.charset.StandardCharsets;

public final class NodeService extends Service {
    private final Handler main = new Handler(Looper.getMainLooper());
    private Thread worker;
    private PowerManager.WakeLock wake;
    private boolean stopping;
    /** Stage 4 PR C2: the configuration downloader, its file watch and its power/data-saver receiver (null until the
     *  engine starts, and whenever they could not be set up: presence never stops the node or the wallet). */
    private PresenceCore.Downloader presence;
    private PresenceAndroid.Watcher presenceWatch;
    private BroadcastReceiver presenceEnergy;
    private PresenceAndroid.DeviceEnergy presenceDevice;
    private android.net.ConnectivityManager.NetworkCallback presenceNetwork;
    private final Messenger messages = new Messenger(new Handler(Looper.getMainLooper(), msg -> {
        if (msg.what == 1 && msg.replyTo != null) {
            Message reply = Message.obtain(null, 1);
            Bundle data = new Bundle(); data.putString("status", Native.status());
            // What the presence screens need from this process, read off the main thread by the downloader.
            PresenceCore.Downloader dl = presence;
            if (dl != null) { data.putString("presenceAnswer", dl.answer); data.putString("presenceDownload", dl.displayState()); }
            reply.setData(data);
            try { msg.replyTo.send(reply); } catch (RemoteException ignored) {}
        } else if (msg.what == 2) requestStop();
        else if (msg.what == 3 && msg.replyTo != null) {
            String command = msg.getData().getString("command", "{}");
            // C1 D4, C2 A2: a withdrawal, mining off or wallet only cancels the download here, before the engine hears of
            // it; the engine then runs a withdrawal ahead of anything queued.
            boolean newlyClosed = presenceBefore(command);
            String result=Native.command(command);
            presenceAfter(command,result,newlyClosed);
            Message reply=Message.obtain(null,3);Bundle data=new Bundle();data.putString("result",result);data.putString("kind",msg.getData().getString("kind","general"));reply.setData(data);
            try { msg.replyTo.send(reply); } catch (RemoteException ignored) {}
        } else if (msg.what == 4 && msg.replyTo != null) {
            // C1 D1: a reviewed observer list, written into incoming/ off the main thread while the gate holds.
            byte[] doc = msg.getData().getByteArray("document"); Messenger to = msg.replyTo; PresenceCore.Downloader dl = presence;
            if (dl == null) { importReply(to, "unavailable"); return true; }
            dl.post(() -> importReply(to, dl.importDoc(doc)));
        }
        return true;
    }));
    private static void importReply(Messenger to, String result) {
        Message reply = Message.obtain(null, 4); Bundle data = new Bundle(); data.putString("result", result == null ? "internal" : result); reply.setData(data);
        try { to.send(reply); } catch (RemoteException ignored) {}
    }
    /** Which downloader latch a wallet command closes (before it is sent) or lifts (once the engine accepted it):
     *  {reason, "close"|"open"}, or null for any other command. */
    private static String[] presenceLatch(String command) {
        try {
            org.json.JSONObject c = new org.json.JSONObject(command); String method = c.optString("method");
            if (method.equals("set_presence")) return new String[]{"withdraw", c.optBoolean("consent", false) ? "open" : "close"};
            if (method.equals("mining")) return new String[]{"mining-off", c.optBoolean("enabled", false) ? "open" : "close"};
            if (method.equals("set_mode")) return new String[]{"wallet-only", c.optString("mode").equals("miner") ? "open" : "close"};
        } catch (org.json.JSONException | RuntimeException ignored) {}
        return null;
    }
    /** The downloader's part of a wallet command before it is sent: a withdrawal, mining off or wallet only cancels now
     *  (no file or network work: it only flags and cancels). */
    private boolean presenceBefore(String command) {
        PresenceCore.Downloader dl = presence; String[] l = presenceLatch(command);
        return dl != null && l != null && l[1].equals("close") && dl.close(l[0]);
    }
    /** After the engine accepted the opposite action (consent, mining on, the miner role), its latch is lifted. */
    private void presenceAfter(String command, String result, boolean newlyClosed) {
        PresenceCore.Downloader dl = presence; String[] l = presenceLatch(command);
        if (dl == null || l == null) return;
        boolean queued; try { queued = new org.json.JSONObject(result).optBoolean("queued", false); } catch (org.json.JSONException | RuntimeException e) { queued = false; }
        if (l[1].equals("open") && queued) dl.reopen(l[0]);
        // Review C2: mining off or wallet only refused by the engine (nothing changed there) lifts the latch it set; a
        // refused withdrawal keeps it (the user's choice is off, whatever the engine could record).
        // (Only a latch this command set: an earlier accepted command for the same reason may still be waiting to run.)
        else if (l[1].equals("close") && !queued && newlyClosed && !l[0].equals("withdraw")) dl.reopen(l[0]);
    }
    private void presenceStart() {
        try {
            java.io.File home = new java.io.File(getFilesDir(), "pocol");
            presenceDevice = new PresenceAndroid.DeviceEnergy(this);
            PresenceCore.Downloader dl = PresenceAndroid.create(home, presenceDevice);
            presenceWatch = new PresenceAndroid.Watcher(home.getAbsolutePath(), dl); presenceWatch.start();
            presenceEnergy = PresenceAndroid.DeviceEnergy.receiver(dl);
            // System broadcasts only (power save, idle, restrict background); nothing else may send to it.
            if (Build.VERSION.SDK_INT >= 33) registerReceiver(presenceEnergy, PresenceAndroid.DeviceEnergy.changes(), Context.RECEIVER_NOT_EXPORTED);
            else registerReceiver(presenceEnergy, PresenceAndroid.DeviceEnergy.changes());
            // C2 A4: network availability and metering changes, filtered to what the downloader uses (no polling).
            presenceNetwork = presenceDevice.callback(dl); presenceDevice.register(presenceNetwork);
            presence = dl; dl.start();
        } catch (RuntimeException e) { presenceStop(); }
    }
    private void presenceStop() {
        PresenceCore.Downloader dl = presence; presence = null;
        if (presenceWatch != null) { presenceWatch.stop(); presenceWatch = null; }
        if (presenceEnergy != null) { try { unregisterReceiver(presenceEnergy); } catch (RuntimeException ignored) {} presenceEnergy = null; }
        if (presenceNetwork != null && presenceDevice != null) { presenceDevice.unregister(presenceNetwork); presenceNetwork = null; }
        if (dl != null) dl.shutdown();
    }
    private final Runnable renew = new Runnable() {
        public void run() {
            if (!stopping && wake != null) { wake.acquire(30 * 60 * 1000L); main.postDelayed(this, 15 * 60 * 1000L); }
        }
    };
    @Override public IBinder onBind(Intent intent) { return messages.getBinder(); }
    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && "STOP".equals(intent.getAction())) { requestStop(); return START_NOT_STICKY; }
        if (worker != null) return START_STICKY;
        NotificationManager nm = getSystemService(NotificationManager.class);
        nm.createNotificationChannel(new NotificationChannel("pocol", "PoCol node", NotificationManager.IMPORTANCE_LOW));
        PendingIntent open = PendingIntent.getActivity(this, 0, new Intent(this, MainActivity.class), PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        PendingIntent stop = PendingIntent.getService(this, 1, new Intent(this, NodeService.class).setAction("STOP"), PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_UPDATE_CURRENT);
        Notification notification = new Notification.Builder(this, "pocol")
            .setContentTitle("PoCol node running").setContentText("Validating PoCol blocks on this phone. Tap to view status.")
            .setSmallIcon(R.mipmap.ic_launcher_monochrome).setContentIntent(open).setOngoing(true)
            .addAction(new Notification.Action.Builder(null, "Stop", stop).build()).build();
        startForeground(1, notification);
        wake = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "PoCol:Node");
        wake.setReferenceCounted(false); renew.run();
        new File(getFilesDir(), "last-result.json").delete();
        worker = new Thread(() -> {
            String result = Native.run(new File(getFilesDir(), "pocol").getAbsolutePath());
            try (FileOutputStream out = openFileOutput("last-result.json", MODE_PRIVATE)) {
                out.write(result.getBytes(StandardCharsets.UTF_8)); out.getFD().sync();
            } catch (IOException ignored) {}
            main.post(() -> { stopForeground(STOP_FOREGROUND_REMOVE); stopSelf(); android.os.Process.killProcess(android.os.Process.myPid()); });
        }, "pocol-host");
        worker.start();
        presenceStart();
        return START_STICKY;
    }
    private void requestStop() {
        if (stopping) return;
        stopping = true;
        PresenceCore.Downloader dl = presence; if (dl != null) dl.close("stopping");
        Native.stop(); main.removeCallbacks(renew);
        if (wake != null && wake.isHeld()) wake.release();
        if (worker == null) { stopSelf(); return; }
        // A bounded stop. The journal's existing crash recovery handles forced termination.
        main.postDelayed(() -> { stopForeground(STOP_FOREGROUND_REMOVE); stopSelf(); android.os.Process.killProcess(android.os.Process.myPid()); }, 10_000);
    }
    @Override public void onTimeout(int startId, int type) { requestStop(); stopSelf(); }
    @Override public void onDestroy() { requestStop(); presenceStop(); super.onDestroy(); }
}
