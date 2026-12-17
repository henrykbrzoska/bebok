package dev.bebok.mobile;

import android.content.Context;
import android.content.Intent;
import androidx.core.content.ContextCompat;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;

/**
 * Minimal Capacitor plugin exposing the "Bebok connected" foreground service
 * to the TypeScript client (WP-3). Registered in MainActivity alongside
 * EngineLauncherPlugin; kept as its own class so the launcher stays untouched.
 *
 * Methods: start({ title?, text? }), stop(), isRunning().
 */
@CapacitorPlugin(name = "ConnectionService")
public class ConnectionServicePlugin extends Plugin {

    @PluginMethod
    public void start(PluginCall call) {
        try {
            Context context = getContext();
            ConnectionService.ensureChannel(context);
            Intent intent = new Intent(context, ConnectionService.class);
            String title = call.getString("title");
            String text = call.getString("text");
            if (title != null) {
                intent.putExtra(ConnectionService.EXTRA_TITLE, title);
            }
            if (text != null) {
                intent.putExtra(ConnectionService.EXTRA_TEXT, text);
            }
            ContextCompat.startForegroundService(context, intent);
            call.resolve();
        } catch (Exception e) {
            call.reject("failed to start connection service: " + e.getMessage(), e);
        }
    }

    @PluginMethod
    public void stop(PluginCall call) {
        try {
            getContext().stopService(new Intent(getContext(), ConnectionService.class));
            call.resolve();
        } catch (Exception e) {
            call.reject("failed to stop connection service: " + e.getMessage(), e);
        }
    }

    @PluginMethod
    public void isRunning(PluginCall call) {
        JSObject ret = new JSObject();
        ret.put("running", ConnectionService.isRunning());
        call.resolve(ret);
    }
}
