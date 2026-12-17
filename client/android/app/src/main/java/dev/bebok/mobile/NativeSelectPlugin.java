package dev.bebok.mobile;

import androidx.appcompat.app.AlertDialog;
import com.getcapacitor.JSArray;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import org.json.JSONException;

/**
 * Shows every HTML {@code <select>} as the standard Android single-choice
 * dialog. The WebView itself picks between a dialog and an anchored dropdown
 * depending on the screen size (tablets / foldables get the dropdown), so the
 * client intercepts the tap and asks this plugin instead
 * ({@code client/src/core/native-select.ts}).
 *
 * pick({ title?, options: string[], selected: number })
 *   -> { index: number }   (-1 when the dialog was dismissed)
 */
@CapacitorPlugin(name = "NativeSelect")
public class NativeSelectPlugin extends Plugin {

    @PluginMethod
    public void pick(PluginCall call) {
        JSArray raw = call.getArray("options");
        if (raw == null) {
            call.reject("options are required");
            return;
        }
        final String[] labels;
        try {
            labels = new String[raw.length()];
            for (int i = 0; i < raw.length(); i++) {
                labels[i] = raw.getString(i);
            }
        } catch (JSONException e) {
            call.reject("options must be strings", e);
            return;
        }
        final int selected = call.getInt("selected", -1);
        final String title = call.getString("title");

        getActivity().runOnUiThread(() -> {
            final boolean[] done = { false };
            AlertDialog.Builder builder = new AlertDialog.Builder(getActivity());
            if (title != null && !title.isEmpty()) {
                builder.setTitle(title);
            }
            builder.setSingleChoiceItems(labels, selected, (dialog, which) -> {
                done[0] = true;
                resolve(call, which);
                dialog.dismiss();
            });
            builder.setOnDismissListener(dialog -> {
                if (!done[0]) {
                    done[0] = true;
                    resolve(call, -1);
                }
            });
            builder.show();
        });
    }

    private static void resolve(PluginCall call, int index) {
        JSObject ret = new JSObject();
        ret.put("index", index);
        call.resolve(ret);
    }
}
