package dev.bebok.mobile;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;
import androidx.core.app.NotificationCompat;

/**
 * Android foreground service keeping the Bebok process alive while the screen
 * is off (WP-3).
 *
 * Why this exists: the mobile client is an Angular bundle in a WebView that
 * holds a persistent SSE connection (`GET /event`) to the engine. When the
 * app goes to the background, Android freezes the process under Doze /
 * app-standby and eventually kills the WebView, which drops the SSE socket -
 * so a `permission.asked` raised by the agent would never reach the phone.
 * A WorkManager/background task cannot hold a long-lived socket either.
 * Only an ongoing foreground service keeps the process and its network
 * connection alive with the screen off.
 *
 * Channel is LOW importance with no sound/vibration so the persistent
 * "Bebok connected" notification is unobtrusive. START_STICKY restarts the
 * service if the system reclaims memory.
 */
public class ConnectionService extends Service {

    public static final String CHANNEL_ID = "bebok-connection";
    public static final int NOTIFICATION_ID = 4201;
    public static final String EXTRA_TITLE = "title";
    public static final String EXTRA_TEXT = "text";

    private static volatile boolean running = false;

    public static boolean isRunning() {
        return running;
    }

    public static void ensureChannel(Context context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            NotificationManager manager = context.getSystemService(NotificationManager.class);
            if (manager != null && manager.getNotificationChannel(CHANNEL_ID) == null) {
                NotificationChannel channel = new NotificationChannel(
                        CHANNEL_ID,
                        "Bebok connection",
                        NotificationManager.IMPORTANCE_LOW);
                channel.setDescription("Keeps the connection to the Bebok engine alive while the screen is off");
                channel.setSound(null, null);
                channel.enableVibration(false);
                channel.setShowBadge(false);
                manager.createNotificationChannel(channel);
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        ensureChannel(this);
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        String title = "Bebok connected";
        String text = "Keeping the connection to the engine alive";
        if (intent != null) {
            String t = intent.getStringExtra(EXTRA_TITLE);
            String b = intent.getStringExtra(EXTRA_TEXT);
            if (t != null && !t.isEmpty()) {
                title = t;
            }
            if (b != null && !b.isEmpty()) {
                text = b;
            }
        }
        Notification notification = buildNotification(title, text);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
        } else {
            startForeground(NOTIFICATION_ID, notification);
        }
        running = true;
        return START_STICKY;
    }

    private Notification buildNotification(String title, String text) {
        Intent open = new Intent(this, MainActivity.class);
        open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        int pendingFlags = PendingIntent.FLAG_UPDATE_CURRENT;
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) {
            pendingFlags |= PendingIntent.FLAG_IMMUTABLE;
        }
        PendingIntent contentIntent = PendingIntent.getActivity(this, 0, open, pendingFlags);
        return new NotificationCompat.Builder(this, CHANNEL_ID)
                .setContentTitle(title)
                .setContentText(text)
                .setSmallIcon(android.R.drawable.stat_sys_download_done)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setContentIntent(contentIntent)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .build();
    }

    @Override
    public void onDestroy() {
        running = false;
        super.onDestroy();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }
}
