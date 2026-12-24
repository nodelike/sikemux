package com.sikemux.device;

import android.accessibilityservice.AccessibilityServiceInfo;
import android.app.UiAutomation;
import android.graphics.Bitmap;
import android.graphics.Rect;
import android.os.Build;
import android.os.Bundle;
import android.os.HandlerThread;
import android.os.Looper;
import android.os.SystemClock;
import android.util.Base64;
import android.view.InputDevice;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.accessibility.AccessibilityNodeInfo;
import android.view.accessibility.AccessibilityWindowInfo;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.InputStreamReader;
import java.io.PrintStream;
import java.lang.reflect.Field;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.BlockingQueue;
import java.util.concurrent.LinkedBlockingQueue;

/**
 * Drives the device for Sikemux from adb's shell, as scrcpy's server does: reads the screen
 * through the accessibility tree and injects touches and keys. One JSON request per line on
 * stdin, one answer per line on stdout, each carrying the request's id.
 */
public final class Main {
    private static final int MAX_DEPTH = 128;
    private static final int PREFETCH_STRATEGY =
            AccessibilityNodeInfo.FLAG_PREFETCH_DESCENDANTS_DEPTH_FIRST
                    | AccessibilityNodeInfo.FLAG_PREFETCH_UNINTERRUPTIBLE;

    private final UiAutomation automation;
    private final PrintStream out;
    private long touchDown;
    private boolean cacheLookupTried;
    private Object interactionClient;
    private Method clearInteractionCache;
    private boolean displayLookupTried;
    private Object displayManager;
    private Method getDisplayInfo;
    private Field logicalWidthField;
    private Field logicalHeightField;
    private Field logicalDensityField;
    private Field rotationField;

    private Main(UiAutomation automation, PrintStream out) {
        this.automation = automation;
        this.out = out;
    }

    public static void main(String[] args) throws Exception {
        Looper.prepareMainLooper();
        HandlerThread thread = new HandlerThread("sikemux-automation");
        thread.start();
        PrintStream out = new PrintStream(new java.io.FileOutputStream(java.io.FileDescriptor.out), true, "UTF-8");
        Main main = new Main(connect(thread.getLooper()), out);
        out.println("{\"type\":\"ready\"}");
        BlockingQueue<String> queue = new LinkedBlockingQueue<>();
        Thread worker = new Thread(() -> {
            while (true) {
                try {
                    main.answer(queue.take());
                } catch (InterruptedException ignored) {
                    return;
                }
            }
        }, "sikemux-worker");
        worker.setDaemon(true);
        worker.start();
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, "UTF-8"));
        String line;
        try {
            while ((line = in.readLine()) != null) {
                queue.put(line);
            }
        } catch (Throwable ignored) {
        }
        System.exit(0);
    }

    private static UiAutomation connect(Looper looper) throws Exception {
        Class<?> connection = Class.forName("android.app.UiAutomationConnection");
        Class<?> contract = Class.forName("android.app.IUiAutomationConnection");
        java.lang.reflect.Constructor<UiAutomation> made =
                UiAutomation.class.getDeclaredConstructor(Looper.class, contract);
        made.setAccessible(true);
        java.lang.reflect.Method connect = UiAutomation.class.getDeclaredMethod("connect", int.class);
        for (int attempt = 0; ; attempt++) {
            UiAutomation automation = made.newInstance(looper, connection.getDeclaredConstructor().newInstance());
            try {
                connect.invoke(automation, UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES);
                try {
                    AccessibilityServiceInfo info = automation.getServiceInfo();
                    if (info != null) {
                        info.flags |= AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
                                | AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS;
                        automation.setServiceInfo(info);
                    }
                } catch (Throwable ignored) {
                }
                return automation;
            } catch (InvocationTargetException error) {
                Throwable cause = error.getCause();
                boolean busy = cause instanceof IllegalStateException
                        && cause.getMessage() != null
                        && cause.getMessage().contains("already registered");
                if (!busy || attempt >= 10) {
                    throw error;
                }
                Thread.sleep(100);
            }
        }
    }

    private void answer(String line) {
        long id = 0;
        JSONObject reply;
        try {
            JSONObject request = new JSONObject(line);
            id = request.optLong("id");
            reply = handle(request);
            reply.put("type", "result");
        } catch (Throwable error) {
            reply = new JSONObject();
            try {
                reply.put("type", "error");
                reply.put("message", String.valueOf(error.getMessage() != null ? error.getMessage() : error));
            } catch (Exception ignored) {
            }
        }
        try {
            reply.put("id", id);
        } catch (Exception ignored) {
        }
        out.println(reply.toString());
    }

    private JSONObject handle(JSONObject request) throws Exception {
        switch (request.getString("type")) {
            case "tree":
                return tree();
            case "gesture":
                gesture(request.getJSONArray("frames"));
                return new JSONObject();
            case "touch":
                touch(request.getString("phase"), (float) request.getDouble("x"), (float) request.getDouble("y"));
                return new JSONObject();
            case "key":
                key(request.getInt("code"), request.optString("phase", "press"));
                return new JSONObject();
            case "text":
                return text(request.getString("text"));
            case "screenshot":
                return screenshot(
                        request.optBoolean("pointSize", false),
                        request.optDouble("scale", 1),
                        request.optString("format", "jpeg"));
            case "rotate":
                if (!automation.setRotation(request.getInt("rotation"))) {
                    throw new IllegalStateException("the device would not turn");
                }
                return new JSONObject();
            default:
                throw new IllegalArgumentException("unknown request " + request.getString("type"));
        }
    }

    private static final class WindowTree {
        final AccessibilityNodeInfo root;
        final JSONArray nodes;

        WindowTree(AccessibilityNodeInfo root, JSONArray nodes) {
            this.root = root;
            this.nodes = nodes;
        }
    }

    private boolean clearCache() {
        if (Build.VERSION.SDK_INT >= 33) {
            try {
                automation.clearCache();
                return true;
            } catch (Throwable ignored) {
                return false;
            }
        }
        try {
            if (!cacheLookupTried) {
                cacheLookupTried = true;
                Class<?> clientClass = Class.forName("android.view.accessibility.AccessibilityInteractionClient");
                interactionClient = clientClass.getMethod("getInstance").invoke(null);
                clearInteractionCache = clientClass.getMethod("clearCache");
            }
            if (interactionClient != null && clearInteractionCache != null) {
                clearInteractionCache.invoke(interactionClient);
                return true;
            }
        } catch (Throwable ignored) {
        }
        return false;
    }

    private static String packageOf(AccessibilityNodeInfo node) {
        if (node == null) {
            return "";
        }
        CharSequence pkg = node.getPackageName();
        return pkg == null ? "" : pkg.toString();
    }

    private AccessibilityNodeInfo activeRoot() {
        if (Build.VERSION.SDK_INT >= 33) {
            try {
                List<AccessibilityWindowInfo> windows = automation.getWindows();
                if (windows != null) {
                    for (AccessibilityWindowInfo window : windows) {
                        if (window != null && window.isActive()) {
                            AccessibilityNodeInfo root = window.getRoot(PREFETCH_STRATEGY);
                            if (root != null) {
                                return root;
                            }
                        }
                    }
                }
            } catch (Throwable ignored) {
            }
        }
        return automation.getRootInActiveWindow();
    }

    private static AccessibilityNodeInfo childOf(AccessibilityNodeInfo node, int index) {
        if (Build.VERSION.SDK_INT >= 33) {
            return node.getChild(index, PREFETCH_STRATEGY);
        }
        return node.getChild(index);
    }

    private WindowTree fallbackWindowTree(String preferredPkg, boolean refreshNodes) {
        try {
            List<AccessibilityWindowInfo> windows = automation.getWindows();
            if (windows == null || windows.isEmpty()) {
                return null;
            }
            List<AccessibilityWindowInfo> apps = new ArrayList<>();
            for (AccessibilityWindowInfo window : windows) {
                if (window != null && window.getType() == AccessibilityWindowInfo.TYPE_APPLICATION) {
                    apps.add(window);
                }
            }
            apps.sort((a, b) -> Integer.compare(b.getLayer(), a.getLayer()));
            WindowTree any = null;
            for (AccessibilityWindowInfo window : apps) {
                AccessibilityNodeInfo candidate = Build.VERSION.SDK_INT >= 33
                        ? window.getRoot(PREFETCH_STRATEGY)
                        : window.getRoot();
                if (candidate == null) {
                    continue;
                }
                JSONArray candidateNodes = new JSONArray();
                if (!walk(candidate, candidateNodes, 0, refreshNodes)) {
                    continue;
                }
                if (preferredPkg.isEmpty() || preferredPkg.equals(packageOf(candidate))) {
                    return new WindowTree(candidate, candidateNodes);
                }
                if (any == null) {
                    any = new WindowTree(candidate, candidateNodes);
                }
            }
            return any;
        } catch (Throwable ignored) {
            return null;
        }
    }

    private JSONObject tree() throws Exception {
        // Compose skips content-changed events without an enabled accessibility service,
        // so clear the in-process node cache before every read.
        boolean refreshNodes = !clearCache();
        AccessibilityNodeInfo root = activeRoot();
        for (int tries = 0; root == null && tries < 30; tries++) {
            Thread.sleep(50);
            refreshNodes = !clearCache();
            root = activeRoot();
        }
        JSONArray nodes = new JSONArray();
        boolean useful = root != null && walk(root, nodes, 0, refreshNodes);
        if (!useful) {
            WindowTree fallback = fallbackWindowTree(packageOf(root), refreshNodes);
            if (fallback != null) {
                root = fallback.root;
                nodes = fallback.nodes;
            }
        }
        JSONObject reply = new JSONObject();
        if (root != null) {
            String pkg = packageOf(root);
            if (!pkg.isEmpty()) {
                reply.put("package", pkg);
            }
            Rect bounds = new Rect();
            root.getBoundsInScreen(bounds);
            reply.put("bounds", rect(bounds));
        }
        reply.put("nodes", nodes);
        int[] display = readDisplayInfo();
        if (display != null) {
            reply.put("display", displayJson(display));
        }
        return reply;
    }

    private int[] readDisplayInfo() {
        try {
            if (!displayLookupTried) {
                displayLookupTried = true;
                Class<?> dmgClass = Class.forName("android.hardware.display.DisplayManagerGlobal");
                displayManager = dmgClass.getDeclaredMethod("getInstance").invoke(null);
                getDisplayInfo = dmgClass.getMethod("getDisplayInfo", int.class);
            }
            if (displayManager == null || getDisplayInfo == null) {
                return null;
            }
            Object info = getDisplayInfo.invoke(displayManager, 0);
            if (info == null) {
                return null;
            }
            if (logicalWidthField == null) {
                Class<?> infoClass = info.getClass();
                logicalWidthField = infoClass.getField("logicalWidth");
                logicalHeightField = infoClass.getField("logicalHeight");
                logicalDensityField = infoClass.getField("logicalDensityDpi");
                rotationField = infoClass.getField("rotation");
            }
            int w = logicalWidthField.getInt(info);
            int h = logicalHeightField.getInt(info);
            int density = logicalDensityField.getInt(info);
            int rotation = rotationField.getInt(info);
            if (w <= 0 || h <= 0 || density <= 0) {
                return null;
            }
            int uprightW = (rotation == 1 || rotation == 3) ? h : w;
            int uprightH = (rotation == 1 || rotation == 3) ? w : h;
            return new int[] {uprightW, uprightH, density, rotation};
        } catch (Throwable ignored) {
            return null;
        }
    }

    private static JSONObject displayJson(int[] info) throws Exception {
        return new JSONObject()
                .put("width", info[0])
                .put("height", info[1])
                .put("density", info[2])
                .put("rotation", info[3]);
    }

    private boolean walk(AccessibilityNodeInfo node, JSONArray nodes, int depth, boolean refreshNodes) throws Exception {
        if (node == null || depth > MAX_DEPTH) {
            return false;
        }
        if (refreshNodes) {
            node.refresh();
        }
        boolean useful = false;
        if (node.isVisibleToUser()) {
            JSONObject read = new JSONObject();
            CharSequence className = node.getClassName();
            read.put("class", className != null ? className.toString() : "");
            CharSequence text = node.isShowingHintText() ? null : node.getText();
            CharSequence description = node.getContentDescription();
            put(read, "text", text);
            put(read, "description", description);
            put(read, "id", node.getViewIdResourceName());
            put(read, "hint", node.getHintText());
            boolean clickable = node.isClickable();
            boolean editable = node.isEditable();
            boolean checkable = node.isCheckable();
            boolean scrollable = node.isScrollable();
            read.put("enabled", node.isEnabled());
            read.put("clickable", clickable);
            read.put("editable", editable);
            read.put("password", node.isPassword());
            read.put("checkable", checkable);
            read.put("checked", node.isChecked());
            read.put("selected", node.isSelected());
            read.put("focused", node.isFocused());
            read.put("scrollable", scrollable);
            Rect bounds = new Rect();
            node.getBoundsInScreen(bounds);
            read.put("bounds", rect(bounds));
            nodes.put(read);
            boolean hasText = (text != null && text.length() > 0)
                    || (description != null && description.length() > 0);
            if (bounds.right > bounds.left
                    && bounds.bottom > bounds.top
                    && (hasText || clickable || editable || checkable || scrollable)) {
                useful = true;
            }
        }
        for (int i = 0; i < node.getChildCount(); i++) {
            if (walk(childOf(node, i), nodes, depth + 1, refreshNodes)) {
                useful = true;
            }
        }
        return useful;
    }

    private static void put(JSONObject read, String key, CharSequence value) throws Exception {
        if (value != null && value.length() > 0) {
            read.put(key, value.toString());
        }
    }

    private static JSONArray rect(Rect bounds) {
        return new JSONArray().put(bounds.left).put(bounds.top).put(bounds.right).put(bounds.bottom);
    }

    /** Fingers that go down on the first frame, follow each frame at its time, and lift after the last. */
    private void gesture(JSONArray frames) throws Exception {
        if (frames.length() == 0) {
            return;
        }
        long down = SystemClock.uptimeMillis();
        float[][] at = points(frames.getJSONObject(0));
        int fingers = at.length;
        if (fingers == 0) {
            return;
        }
        int downCount = 0;
        try {
            inject(down, MotionEvent.ACTION_DOWN, at, 1);
            downCount = 1;
            for (int finger = 1; finger < fingers; finger++) {
                inject(down, MotionEvent.ACTION_POINTER_DOWN | (finger << MotionEvent.ACTION_POINTER_INDEX_SHIFT), at, finger + 1);
                downCount = finger + 1;
            }
            for (int i = 1; i < frames.length(); i++) {
                JSONObject frame = frames.getJSONObject(i);
                long due = down + (long) (frame.getDouble("t") * 1000);
                long wait = due - SystemClock.uptimeMillis();
                if (wait > 0) {
                    Thread.sleep(wait);
                }
                float[][] next = points(frame);
                if (next.length < fingers) {
                    throw new IllegalArgumentException("gesture frame has fewer pointers than started");
                }
                at = next;
                inject(down, MotionEvent.ACTION_MOVE, at, fingers);
            }
        } finally {
            if (downCount > 0) {
                for (int finger = downCount - 1; finger > 0; finger--) {
                    inject(down, MotionEvent.ACTION_POINTER_UP | (finger << MotionEvent.ACTION_POINTER_INDEX_SHIFT), at, finger + 1);
                }
                inject(down, MotionEvent.ACTION_UP, at, 1);
            }
        }
    }

    private static float[][] points(JSONObject frame) throws Exception {
        JSONArray pointers = frame.getJSONArray("pointers");
        float[][] at = new float[pointers.length()][2];
        for (int i = 0; i < pointers.length(); i++) {
            at[i][0] = (float) pointers.getJSONArray(i).getDouble(0);
            at[i][1] = (float) pointers.getJSONArray(i).getDouble(1);
        }
        return at;
    }

    /** One finger the person moves by hand, from a down to an up. */
    private void touch(String phase, float x, float y) {
        float[][] at = {{x, y}};
        switch (phase) {
            case "down":
                touchDown = SystemClock.uptimeMillis();
                inject(touchDown, MotionEvent.ACTION_DOWN, at, 1);
                break;
            case "move":
                inject(touchDown, MotionEvent.ACTION_MOVE, at, 1);
                break;
            default:
                inject(touchDown, MotionEvent.ACTION_UP, at, 1);
        }
    }

    private void inject(long down, int action, float[][] at, int fingers) {
        MotionEvent.PointerProperties[] properties = new MotionEvent.PointerProperties[fingers];
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[fingers];
        for (int i = 0; i < fingers; i++) {
            properties[i] = new MotionEvent.PointerProperties();
            properties[i].id = i;
            properties[i].toolType = MotionEvent.TOOL_TYPE_FINGER;
            coords[i] = new MotionEvent.PointerCoords();
            coords[i].x = at[i][0];
            coords[i].y = at[i][1];
            coords[i].pressure = 1;
            coords[i].size = 1;
        }
        MotionEvent event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, fingers, properties, coords,
                0, 0, 1, 1, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            automation.injectInputEvent(event, false);
        } finally {
            event.recycle();
        }
    }

    private void key(int code, String phase) {
        long now = SystemClock.uptimeMillis();
        if (!phase.equals("up")) {
            automation.injectInputEvent(
                    new KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, 0,
                            KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD),
                    false);
        }
        if (!phase.equals("down")) {
            automation.injectInputEvent(
                    new KeyEvent(now, SystemClock.uptimeMillis(), KeyEvent.ACTION_UP, code, 0, 0,
                            KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD),
                    false);
        }
    }

    /**
     * Types as a keyboard would. Characters no key makes, such as emoji, go in through the
     * focused field's text instead.
     */
    private JSONObject text(String text) throws Exception {
        KeyEvent[] keys = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD).getEvents(text.toCharArray());
        if (keys != null) {
            long downTime = SystemClock.uptimeMillis();
            for (KeyEvent key : keys) {
                long now = SystemClock.uptimeMillis();
                if (key.getAction() == KeyEvent.ACTION_DOWN) {
                    downTime = now;
                }
                int source = key.getSource() != 0 ? key.getSource() : InputDevice.SOURCE_KEYBOARD;
                KeyEvent timed = new KeyEvent(
                        downTime,
                        now,
                        key.getAction(),
                        key.getKeyCode(),
                        key.getRepeatCount(),
                        key.getMetaState(),
                        key.getDeviceId(),
                        key.getScanCode(),
                        key.getFlags(),
                        source);
                automation.injectInputEvent(timed, false);
                if (key.getAction() == KeyEvent.ACTION_UP) {
                    Thread.sleep(5);
                }
            }
            return new JSONObject();
        }
        clearCache();
        AccessibilityNodeInfo root = automation.getRootInActiveWindow();
        AccessibilityNodeInfo field = root == null ? null : root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT);
        if (field == null || !field.isEditable()) {
            throw new IllegalStateException("no text field has the keyboard; tap one first");
        }
        CharSequence was = field.getText();
        String now = (was == null || field.isShowingHintText() ? "" : was.toString()) + text;
        Bundle arguments = new Bundle();
        arguments.putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, now);
        if (!field.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, arguments)) {
            throw new IllegalStateException("the field would not take the text");
        }
        return new JSONObject();
    }

    private JSONObject screenshot(boolean pointSize, double scale, String format) throws Exception {
        int[] display = readDisplayInfo();
        if (pointSize && display != null && display[2] > 0) {
            scale = 160.0 / display[2];
        }
        Bitmap shot = automation.takeScreenshot();
        if (shot == null) {
            throw new IllegalStateException("the screen could not be read");
        }
        Bitmap sized = shot;
        try {
            int width = Math.max(1, (int) Math.round(shot.getWidth() * scale));
            int height = Math.max(1, (int) Math.round(shot.getHeight() * scale));
            if (scale != 1) {
                sized = Bitmap.createScaledBitmap(shot, width, height, true);
            }
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            boolean png = format.equals("png");
            sized.compress(png ? Bitmap.CompressFormat.PNG : Bitmap.CompressFormat.JPEG, 80, bytes);
            JSONObject reply = new JSONObject();
            reply.put(png ? "png" : "jpeg", Base64.encodeToString(bytes.toByteArray(), Base64.NO_WRAP));
            reply.put("width", width);
            reply.put("height", height);
            if (display != null) {
                reply.put("display", displayJson(display));
            }
            return reply;
        } finally {
            if (sized != shot) {
                sized.recycle();
            }
            shot.recycle();
        }
    }
}
