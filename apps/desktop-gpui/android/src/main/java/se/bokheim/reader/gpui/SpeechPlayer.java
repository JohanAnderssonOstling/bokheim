package se.bokheim.reader.gpui;

import android.os.Looper;
import android.util.Log;
import androidx.media3.common.MediaItem;
import androidx.media3.common.MediaMetadata;
import androidx.media3.common.PlaybackParameters;
import androidx.media3.common.Player;
import androidx.media3.common.SimpleBasePlayer;
import com.google.common.util.concurrent.Futures;
import com.google.common.util.concurrent.ListenableFuture;
import java.util.Collections;
import org.json.JSONObject;

/** Media3 controls the native speech queue; Rust pushes state when it changes. */
@androidx.annotation.OptIn(markerClass = androidx.media3.common.util.UnstableApi.class)
final class SpeechPlayer extends SimpleBasePlayer {
    private static native String nativeState(long id);
    private static native boolean nativeControl(long id, String command);
    static java.util.function.LongFunction<String> stateProvider = SpeechPlayer::nativeState;
    static java.util.function.BiPredicate<Long, String> controlSender = SpeechPlayer::nativeControl;
    private static final Player.Commands COMMANDS = new Player.Commands.Builder().addAll(
        Player.COMMAND_PLAY_PAUSE, Player.COMMAND_STOP, Player.COMMAND_GET_CURRENT_MEDIA_ITEM,
        Player.COMMAND_GET_TIMELINE, Player.COMMAND_GET_METADATA, Player.COMMAND_RELEASE,
        Player.COMMAND_SEEK_BACK, Player.COMMAND_SEEK_FORWARD).build();
    private long id;
    private long chapter;
    private String lastState;
    private State state = new State.Builder().setAvailableCommands(COMMANDS).build();

    SpeechPlayer() { super(Looper.getMainLooper()); }
    long sessionId() { return id; }
    long chapter() { return chapter; }

    void begin(long next) {
        if (id != 0 && id != next) controlSender.test(id, "stop");
        id = next;
        lastState = null;
        refresh();
    }

    void refresh() {
        if (id == 0) return;
        try {
            String encoded = stateProvider.apply(id);
            if (encoded == null || encoded.isEmpty()) { clear(); return; }
            if (encoded.equals(lastState)) return;
            JSONObject data = new JSONObject(encoded);
            chapter = data.optLong("chapterKey");
            MediaMetadata metadata = PlaybackMetadata.chapter(PlaybackMetadata.book(data), data.optString("chapter"));
            MediaItem item = new MediaItem.Builder().setMediaId(Long.toString(id)).setMediaMetadata(metadata).build();
            state = new State.Builder().setAvailableCommands(COMMANDS)
                .setPlaylist(Collections.singletonList(new MediaItemData.Builder(item.mediaId)
                    .setMediaItem(item).setMediaMetadata(metadata).setIsSeekable(false).build()))
                .setPlayWhenReady(!data.getBoolean("paused"), Player.PLAY_WHEN_READY_CHANGE_REASON_USER_REQUEST)
                .setPlaybackState(data.optBoolean("preparing") ? Player.STATE_BUFFERING : Player.STATE_READY)
                .setPlaybackParameters(new PlaybackParameters((float) data.optDouble("rate", 1.0))).build();
            lastState = encoded;
            invalidateState();
        } catch (Exception error) {
            Log.e("Bokheim", "Could not update speech player", error);
            controlSender.test(id, "stop");
            clear();
        }
    }

    void clear() {
        id = 0;
        lastState = null;
        state = new State.Builder().setAvailableCommands(COMMANDS).build();
        invalidateState();
    }

    void skip(boolean forward) { command(forward ? "forward" : "back"); }
    void continueReading() { if (getPlayWhenReady()) command("resume"); }

    private void command(String action) {
        if (id != 0 && controlSender.test(id, action)) {
            if ("stop".equals(action)) clear();
            else refresh();
        }
    }

    @Override protected State getState() { return state; }
    @Override protected ListenableFuture<?> handleSetPlayWhenReady(boolean play) {
        command(play ? "resume" : "pause");
        return Futures.immediateVoidFuture();
    }
    @Override protected ListenableFuture<?> handleStop() { command("stop"); return Futures.immediateVoidFuture(); }
    @Override protected ListenableFuture<?> handleRelease() { command("stop"); return Futures.immediateVoidFuture(); }
    @Override protected ListenableFuture<?> handleSeek(int index, long positionMs, int command) {
        skip(command == Player.COMMAND_SEEK_FORWARD);
        return Futures.immediateVoidFuture();
    }
}
