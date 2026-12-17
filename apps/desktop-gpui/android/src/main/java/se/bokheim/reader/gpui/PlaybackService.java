package se.bokheim.reader.gpui;

import android.app.PendingIntent;
import android.content.Context;
import android.content.BroadcastReceiver;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioFocusRequest;
import android.media.AudioManager;
import android.net.Uri;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.os.Bundle;
import android.os.PowerManager;
import android.util.Log;
import android.view.KeyEvent;

import androidx.media3.common.AudioAttributes;
import androidx.media3.common.C;
import androidx.media3.common.MediaItem;
import androidx.media3.common.MediaMetadata;
import androidx.media3.common.PlaybackException;
import androidx.media3.common.Player;
import androidx.media3.exoplayer.ExoPlayer;
import androidx.media3.session.MediaSession;
import androidx.media3.session.MediaSessionService;
import androidx.media3.session.CommandButton;
import androidx.media3.session.SessionCommand;
import androidx.media3.session.SessionCommands;
import androidx.media3.session.SessionResult;
import com.google.common.util.concurrent.Futures;
import com.google.common.util.concurrent.ListenableFuture;

import org.json.JSONObject;
import java.io.File;

/** Owns audio independently of the GameActivity, including focus and media buttons. */
@androidx.annotation.OptIn(markerClass = androidx.media3.common.util.UnstableApi.class)
public final class PlaybackService extends MediaSessionService {
    private static native int nativeReadAudio(long id, long offset, byte[] buffer, int bufferOffset, int length);
    private static native void nativeInterruptAudio(long id);
    static java.util.function.LongConsumer sourceInterrupt = PlaybackService::nativeInterruptAudio;

    interface AudioReader { int read(long id, long offset, byte[] buffer, int bufferOffset, int length); }

    static final class AudioSource extends androidx.media3.datasource.BaseDataSource {
        private long id, position, remaining;
        private Uri uri;
        private final AudioReader reader;
        AudioSource() { this(PlaybackService::nativeReadAudio); }
        AudioSource(AudioReader reader) { super(true); this.reader = reader; }
        @Override public long open(androidx.media3.datasource.DataSpec spec) throws java.io.IOException {
            transferInitializing(spec);
            id = Long.parseLong(spec.uri.getHost());
            position = spec.position;
            long length = Long.parseLong(spec.uri.getLastPathSegment());
            if (position > length) throw new java.io.IOException("Audio position exceeds file length");
            remaining = length - position;
            if (spec.length != C.LENGTH_UNSET) remaining = Math.min(remaining, spec.length);
            uri = spec.uri;
            transferStarted(spec);
            return remaining;
        }
        @Override public int read(byte[] buffer, int offset, int length) throws java.io.IOException {
            if (length == 0) return 0;
            if (remaining == 0) return C.RESULT_END_OF_INPUT;
            int requested = (int) Math.min(Math.min(length, remaining), 256 * 1024);
            // Fill Media3's existing buffer instead of allocating a Java array for each read.
            int count = reader.read(id, position, buffer, offset, requested);
            if (count <= 0 || count > requested) throw new java.io.IOException("Could not read audiobook stream");
            position += count;
            remaining -= count;
            bytesTransferred(count);
            return count;
        }
        @Override public Uri getUri() { return uri; }
        @Override public void close() {
            if (uri != null) { uri = null; transferEnded(); }
        }
    }

    static final SessionCommand SKIP_BACK = new SessionCommand("bokheim.skip_back", Bundle.EMPTY);
    static final SessionCommand SKIP_FORWARD = new SessionCommand("bokheim.skip_forward", Bundle.EMPTY);

    static final SessionCommand PREVIOUS_CHAPTER = new SessionCommand("bokheim.previous_chapter", Bundle.EMPTY);
    static final SessionCommand NEXT_CHAPTER = new SessionCommand("bokheim.next_chapter", Bundle.EMPTY);
    private static final Player.Commands PLAYER_COMMANDS = MediaSession.ConnectionResult.DEFAULT_PLAYER_COMMANDS.buildUpon()
        .remove(Player.COMMAND_SEEK_TO_PREVIOUS).remove(Player.COMMAND_SEEK_TO_PREVIOUS_MEDIA_ITEM)
        .remove(Player.COMMAND_SEEK_TO_NEXT).remove(Player.COMMAND_SEEK_TO_NEXT_MEDIA_ITEM).build();

    private static SessionCommands sessionCommands(Player player) {
        SessionCommands.Builder commands = MediaSession.ConnectionResult.DEFAULT_SESSION_COMMANDS.buildUpon().add(SKIP_BACK).add(SKIP_FORWARD);
        if (player instanceof ChapterPlayer) commands.add(PREVIOUS_CHAPTER).add(NEXT_CHAPTER);
        return commands.build();
    }

    static final class PlaybackControls implements MediaSession.Callback {
        @Override public MediaSession.ConnectionResult onConnect(MediaSession session, MediaSession.ControllerInfo controller) {
            return new MediaSession.ConnectionResult.AcceptedResultBuilder(session)
                .setAvailableSessionCommands(sessionCommands(session.getPlayer()))
                .setAvailablePlayerCommands(PLAYER_COMMANDS)
                .build();
        }

        @Override public boolean onMediaButtonEvent(MediaSession session, MediaSession.ControllerInfo controller, Intent intent) {
            KeyEvent key = intent.getParcelableExtra(Intent.EXTRA_KEY_EVENT);
            if (session.getPlayer() instanceof SpeechPlayer && key != null
                && (key.getKeyCode() == KeyEvent.KEYCODE_MEDIA_PREVIOUS || key.getKeyCode() == KeyEvent.KEYCODE_MEDIA_NEXT)) {
                if (key.getAction() == KeyEvent.ACTION_DOWN && key.getRepeatCount() == 0)
                    ((SpeechPlayer) session.getPlayer()).skip(key.getKeyCode() == KeyEvent.KEYCODE_MEDIA_NEXT);
                return true;
            }
            return MediaSession.Callback.super.onMediaButtonEvent(session, controller, intent);
        }

        @Override public ListenableFuture<SessionResult> onCustomCommand(MediaSession session, MediaSession.ControllerInfo controller, SessionCommand command, Bundle args) {
            Player player = session.getPlayer();
            if (SKIP_BACK.equals(command)) player.seekBack();
            else if (SKIP_FORWARD.equals(command)) player.seekForward();
            else if (player instanceof ChapterPlayer && PREVIOUS_CHAPTER.equals(command)) ((ChapterPlayer) player).previousChapter();
            else if (player instanceof ChapterPlayer && NEXT_CHAPTER.equals(command)) ((ChapterPlayer) player).nextChapter();
            else return Futures.immediateFuture(new SessionResult(SessionResult.RESULT_ERROR_NOT_SUPPORTED));
            return Futures.immediateFuture(new SessionResult(SessionResult.RESULT_SUCCESS));
        }
    }
    // Commands stay in-process; exported service intents cannot supply file paths.
    private static final java.util.ArrayDeque<JSONObject> pendingCommands = new java.util.ArrayDeque<>();
    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static PlaybackService instance;
    private ExoPlayer player;
    private MediaSession session;
    private ChapterPlayer sessionPlayer;
    private SpeechPlayer speechPlayer;
    private AudioManager audio;
    private AudioFocusRequest focus;
    private PowerManager.WakeLock wakeLock;
    private boolean hasFocus;
    private final BroadcastReceiver noisy = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            if (AudioManager.ACTION_AUDIO_BECOMING_NOISY.equals(intent.getAction())) session.getPlayer().pause();
        }
    };
    private long bookId;
    private long sequence;
    private boolean releasing;
    private boolean stopping;
    private boolean sourceDetached;
    private String activeSource = "", audioSource = "";
    private long sleepDeadline = -1;
    private long sleepChapter = -1;
    private long sleepDuration;
    private long shownSleepMinute = -1;
    private final StringBuilder playbackState = new StringBuilder(384);
    private android.hardware.SensorManager sensors;
    private boolean shakeListening;
    private boolean shakePeak;
    private long firstShakePeak = -1;
    private long lastShakeReset = -1;
    private final android.hardware.SensorEventListener shakeListener = new android.hardware.SensorEventListener() {
        @Override public void onAccuracyChanged(android.hardware.Sensor sensor, int accuracy) {}
        @Override public void onSensorChanged(android.hardware.SensorEvent event) {
            float x = event.values[0], y = event.values[1], z = event.values[2];
            handleShakeAcceleration((float) Math.sqrt(x * x + y * y + z * z) / android.hardware.SensorManager.GRAVITY_EARTH,
                android.os.SystemClock.elapsedRealtime());
        }
    };

    private static native void nativePlaybackState(String state);
    // Injectable transport for service tests; production forwards to Rust persistence.
    static java.util.function.Consumer<String> stateListener = PlaybackService::nativePlaybackState;

    public static void dispatch(Context context, String command, boolean speech) {
        MAIN.post(() -> {
            try {
                JSONObject data = new JSONObject(command).put("speech", speech);
                if (instance != null && !instance.stopping) {
                    instance.execute(data);
                } else if ((speech ? "start" : "load").equals(data.getString("command")) || "sleep".equals(data.getString("command")) || !pendingCommands.isEmpty()) {
                    // User-initiated opening from the activity. Media3 promotes
                    // the service to foreground as playback starts.
                    boolean start = pendingCommands.isEmpty();
                    pendingCommands.addLast(data);
                    try { if (start) context.startService(new Intent(context, PlaybackService.class)); }
                    catch (RuntimeException error) { pendingCommands.remove(data); throw error; }
                } else if (!speech) {
                    reportFailure(data.optLong("id"), "The audiobook service has stopped");
                }
            } catch (Exception error) {
                try { commandFailed(new JSONObject(command).put("speech", speech), error); }
                catch (Exception ignored) { Log.e("Bokheim", "Invalid audiobook command", error); }
            }
        });
    }

    // Run before GameActivity waits for native teardown, while callbacks can
    // still save the final position and release native playback waiters.
    static void stopForAppClose(Context context) {
        pendingCommands.clear();
        if (instance != null) {
            PlaybackService service = instance;
            service.stopPlayback(true);
            service.releasePlayback();
        }
        context.stopService(new Intent(context, PlaybackService.class));
    }

    private void stopPlayback(boolean stopService) {
        if (session.getPlayer() == sessionPlayer) sourceDetached = !stopService;
        stopping = stopService && speechPlayer.sessionId() == 0;
        if (stopService) closeSource(sessionPlayer);
        publish(true, null);
        bookId = 0;
        player.stop();
        player.clearMediaItems();
        scheduleTick();
        if (stopping) stopSelf();
    }

    @Override public void onCreate() {
        super.onCreate();
        instance = this;
        sensors = (android.hardware.SensorManager) getSystemService(Context.SENSOR_SERVICE);
        audio = getSystemService(AudioManager.class);
        focus = new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(new android.media.AudioAttributes.Builder().setUsage(android.media.AudioAttributes.USAGE_MEDIA)
                .setContentType(android.media.AudioAttributes.CONTENT_TYPE_SPEECH).build())
            .setOnAudioFocusChangeListener(this::focusChanged, MAIN).build();
        wakeLock = getSystemService(PowerManager.class).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Bokheim:Playback");
        wakeLock.setReferenceCounted(false);
        player = new ExoPlayer.Builder(this)
            .setMediaSourceFactory(new androidx.media3.exoplayer.source.DefaultMediaSourceFactory(
                new androidx.media3.datasource.DefaultDataSource.Factory(this, AudioSource::new)))
            .setAudioAttributes(new AudioAttributes.Builder()
                .setUsage(C.USAGE_MEDIA).setContentType(C.AUDIO_CONTENT_TYPE_SPEECH).build(), false)
            .setSeekBackIncrementMs(15_000)
            .setSeekForwardIncrementMs(30_000)
            .build();
        speechPlayer = new SpeechPlayer();
        Intent open = new Intent(this, MainActivity.class).setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
        sessionPlayer = new ChapterPlayer(player, position -> {
            try { stateListener.accept(new JSONObject().put("id", bookId).put("sequence", sequence).put("seekTarget", position).toString()); }
            catch (org.json.JSONException error) { Log.e("Bokheim", "Could not request chapter seek", error); }
        });
        session = new MediaSession.Builder(this, sessionPlayer)
            .setCallback(new PlaybackControls())
            .setSessionActivity(PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE))
            .build();
        // Rust dispatches directly instead of binding a MediaController, so
        // onGetSession is not invoked to register this session automatically.
        // Registration enables Media3 notification and foreground management.
        updateButtons();
        addSession(session);
        player.addListener(new Player.Listener() {
            @Override public void onPositionDiscontinuity(Player.PositionInfo oldPosition, Player.PositionInfo newPosition, int reason) {
                if (bookId != 0 && reason == Player.DISCONTINUITY_REASON_SEEK) sourceInterrupt.accept(bookId);
            }
            @Override public void onEvents(Player ignored, Player.Events events) {
                if (releasing) return;
                if (bookId != 0 && player.getPlayWhenReady()) activate(sessionPlayer);
                if (session.getPlayer() == sessionPlayer && bookId != 0 && player.getPlaybackState() == Player.STATE_IDLE
                    && player.getCurrentMediaItem() != null && player.getPlayerError() == null) closeSource(sessionPlayer);
                updateSleepTimer(android.os.SystemClock.elapsedRealtime());
                releaseFocusIfPaused();
                publish(false, null, events.contains(Player.EVENT_POSITION_DISCONTINUITY));
            }
            @Override public void onPlayerError(PlaybackException error) { publishFailure(false, error); }
        });
        speechPlayer.addListener(new Player.Listener() {
            @Override public void onEvents(Player ignored, Player.Events events) {
                if (releasing) return;
                if (!sourceDetached && speechPlayer.sessionId() == 0) { closeSource(speechPlayer); scheduleTick(); }
                releaseFocusIfPaused();
            }
        });
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(noisy, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY), Context.RECEIVER_NOT_EXPORTED);
        else registerReceiver(noisy, new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
    }

    private void activate(Player next) {
        String source = next == speechPlayer ? "speech:" + speechPlayer.sessionId() : "audio:" + audioSource;
        boolean switched = session.getPlayer() != next;
        sourceDetached = false;
        if (!switched && source.equals(activeSource)) return;
        if (switched) {
            Player previous = session.getPlayer();
            previous.pause();
            if (previous.isCommandAvailable(Player.COMMAND_SET_VOLUME)) previous.setVolume(1f);
            session.setPlayer(next);
            updateButtons();
        }
        activeSource = source;
        retargetSleep();
    }

    private void closeSource(Player source) {
        if (session.getPlayer() != source) return;
        activeSource = "";
        clearSleepTimer();
        publishSleep();
    }

    private void updateButtons() {
        boolean speech = session.getPlayer() == speechPlayer;
        SessionCommands commands = sessionCommands(session.getPlayer());
        for (MediaSession.ControllerInfo controller : session.getConnectedControllers()) session.setAvailableCommands(controller, commands, PLAYER_COMMANDS);
        java.util.List<CommandButton> buttons = new java.util.ArrayList<>();
        buttons.add(new CommandButton.Builder(speech ? CommandButton.ICON_PREVIOUS : CommandButton.ICON_SKIP_BACK_15)
            .setDisplayName(speech ? UiText.COMMON_PREVIOUS_PASSAGE : UiText.COMMON_BACK_15_SECONDS)
            .setSessionCommand(SKIP_BACK).setSlots(CommandButton.SLOT_BACK).build());
        buttons.add(new CommandButton.Builder(speech ? CommandButton.ICON_NEXT : CommandButton.ICON_SKIP_FORWARD_30)
            .setDisplayName(speech ? UiText.COMMON_NEXT_PASSAGE : UiText.COMMON_FORWARD_30_SECONDS)
            .setSessionCommand(SKIP_FORWARD).setSlots(CommandButton.SLOT_FORWARD).build());
        if (!speech) {
            buttons.add(new CommandButton.Builder(CommandButton.ICON_PREVIOUS).setDisplayName(UiText.AUDIOBOOK_PREVIOUS_CHAPTER)
                .setSessionCommand(PREVIOUS_CHAPTER).setSlots(CommandButton.SLOT_OVERFLOW).build());
            buttons.add(new CommandButton.Builder(CommandButton.ICON_NEXT).setDisplayName(UiText.AUDIOBOOK_NEXT_CHAPTER)
                .setSessionCommand(NEXT_CHAPTER).setSlots(CommandButton.SLOT_OVERFLOW).build());
        }
        session.setMediaButtonPreferences(buttons);
    }

    void focusChanged(int change) {
        if (change < 0) {
            session.getPlayer().pause();
            updateFocus();
        }
    }

    private void releaseFocusIfPaused() {
        if (!session.getPlayer().getPlayWhenReady() || session.getPlayer().getPlayerError() != null) updateFocus();
    }

    private void updateFocus() {
        if (releasing) return;
        Player active = session.getPlayer();
        boolean playing = active.getPlayWhenReady() && active.getPlayerError() == null
            && (active.getPlaybackState() == Player.STATE_READY || active.getPlaybackState() == Player.STATE_BUFFERING);
        if (playing && !hasFocus) {
            hasFocus = audio.requestAudioFocus(focus) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
            if (!hasFocus) { active.pause(); playing = false; }
        }
        if (playing && !wakeLock.isHeld()) wakeLock.acquire();
        if (!playing) {
            if (wakeLock.isHeld()) wakeLock.release();
            if (hasFocus) { audio.abandonAudioFocusRequest(focus); hasFocus = false; }
        }
    }

    @Override public void onUpdateNotification(MediaSession mediaSession, boolean foregroundRequired) {
        super.onUpdateNotification(mediaSession, foregroundRequired);
        // Media3 enqueues foreground promotion first, as required before focus on Android 15+.
        MAIN.post(this::updateFocus);
    }

    @Override public MediaSession onGetSession(MediaSession.ControllerInfo controller) {
        return controller.getUid() == android.os.Process.myUid() || controller.isTrusted() ? session : null;
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        int result = super.onStartCommand(intent, flags, startId);
        while (!pendingCommands.isEmpty()) {
            JSONObject command = pendingCommands.removeFirst();
            try { execute(command); }
            catch (Exception error) {
                commandFailed(command, error);
                stopSelf();
            }
        }
        return result;
    }

    private void execute(JSONObject command) throws Exception {
        String action = command.getString("command");
        if ("sleep".equals(action)) {
            if (command.optBoolean("ifIdle") && (sourceDetached || bookId != 0 || speechPlayer.sessionId() != 0)) return;
            clearSleepTimer();
            if (!command.isNull("remaining")) {
                sleepDuration = Math.max(0, command.getLong("remaining"));
                sleepDeadline = android.os.SystemClock.elapsedRealtime() + sleepDuration;
            } else if (command.optBoolean("endOfChapter")) sleepChapter = currentChapter();
            startShakeListening();
            updateSleepTimer(android.os.SystemClock.elapsedRealtime());
            publishSleep();
            scheduleTick();
            return;
        }
        long id = command.getLong("id");
        if ("sleepChapterFinished".equals(action)) {
            if (command.optBoolean("speech") && id == speechPlayer.sessionId() && session.getPlayer() == speechPlayer) {
                if (sleepChapter >= 0 && command.optLong("chapter", -1) == sleepChapter) expireSleep();
                else speechPlayer.continueReading();
            }
            return;
        }
        if (command.optBoolean("speech")) {
            if ("start".equals(action)) speechPlayer.begin(id);
            else if (id == speechPlayer.sessionId()) {
                if ("update".equals(action)) speechPlayer.refresh();
                else if ("stop".equals(action) || "detach".equals(action)) {
                    if (session.getPlayer() == speechPlayer) sourceDetached = "detach".equals(action);
                    if ("stop".equals(action)) closeSource(speechPlayer);
                    speechPlayer.clear();
                }
            }
            if (speechPlayer.getPlayWhenReady()) activate(speechPlayer);
            updateSleepTimer(android.os.SystemClock.elapsedRealtime());
            return;
        }
        if ("load".equals(action)) {
            stopping = false;
            publish(true, null);
            bookId = 0;
            player.stop();
            player.clearMediaItems();
            bookId = id;
            sequence = command.optLong("sequence");
            MediaMetadata bookMetadata = PlaybackMetadata.book(command);
            sessionPlayer.configure(command, bookMetadata);
            audioSource = command.optString("source", Long.toString(id));
            MediaItem item = new MediaItem.Builder()
                .setMediaId(Long.toString(id))
                .setUri(command.isNull("path") ? Uri.parse("bokheim-audio://" + id + "/" + command.getLong("length")) : Uri.fromFile(new File(command.getString("path"))))
                .setMimeType("audio/mp4").setMediaMetadata(bookMetadata).build();
            player.setPlaybackSpeed((float) command.optDouble("speed", 1.0));
            player.setMediaItem(item, command.optLong("position"));
            player.setPlayWhenReady(command.optBoolean("playWhenReady", true));
            player.prepare();
            if (session.getPlayer() == sessionPlayer || command.optBoolean("playWhenReady", true) || speechPlayer.sessionId() == 0) activate(sessionPlayer);
            scheduleTick();
        } else if (id == bookId) {
            switch (action) {
                case "pause":
                    sequence = command.getLong("sequence");
                    player.pause();
                    break;
                case "resume":
                    sequence = command.getLong("sequence");
                    activate(sessionPlayer);
                    if (player.getPlaybackState() == Player.STATE_ENDED) player.seekTo(0);
                    if (player.getPlaybackState() == Player.STATE_IDLE) player.prepare();
                    player.play();
                    break;
                case "seek":
                    sequence = command.getLong("sequence");
                    sessionPlayer.clearPendingSeek();
                    player.seekTo(command.getLong("position"));
                    break;
                case "artwork":
                    MediaItem current = player.getCurrentMediaItem();
                    if (current != null) {
                        MediaMetadata updated = current.mediaMetadata.buildUpon().setArtworkData(PlaybackMetadata.artwork(command), MediaMetadata.PICTURE_TYPE_FRONT_COVER).build();
                        sessionPlayer.setArtwork(updated);
                        player.replaceMediaItem(0, current.buildUpon().setMediaMetadata(updated).build());
                    }
                    break;
                case "speed": player.setPlaybackSpeed((float) command.getDouble("speed")); break;
                case "detach":
                case "stop":
                    stopPlayback("stop".equals(action));
                    break;
                default: throw new IllegalArgumentException("Unknown audiobook command: " + action);
            }
        }
        publish(false, null);
    }

    private void startShakeListening() {
        if (shakeListening || sensors == null || (sleepDeadline < 0 && sleepChapter < 0)) return;
        android.hardware.Sensor sensor = sensors.getDefaultSensor(android.hardware.Sensor.TYPE_ACCELEROMETER);
        if (sensor != null) shakeListening = sensors.registerListener(shakeListener, sensor, android.hardware.SensorManager.SENSOR_DELAY_GAME);
    }

    private void stopShakeListening() {
        if (shakeListening) sensors.unregisterListener(shakeListener);
        shakeListening = false;
        shakePeak = false;
        firstShakePeak = -1;
        lastShakeReset = -1;
    }

    // Two distinct strong impulses reject ordinary handling; a cooldown avoids
    // extending several chapters during one shake gesture.
    void handleShakeAcceleration(float gravity, long now) {
        if (sleepDeadline < 0 && sleepChapter < 0) return;
        if (gravity < 1.5f) { shakePeak = false; return; }
        if (gravity < 2.7f || shakePeak) return;
        shakePeak = true;
        if (lastShakeReset >= 0 && now - lastShakeReset < 2000) return;
        if (firstShakePeak < 0 || now - firstShakePeak > 700) { firstShakePeak = now; return; }
        firstShakePeak = -1;
        lastShakeReset = now;
        resetSleepFromShake(now);
    }

    private void resetSleepFromShake(long now) {
        if (sleepDeadline >= 0) sleepDeadline = now + sleepDuration;
        else if (sleepChapter >= 0 && session.getPlayer() == sessionPlayer) {
            int next = sessionPlayer.nextSleepChapter((int) sleepChapter);
            if (next == sleepChapter) return;
            sleepChapter = next;
        } else return;
        updateSleepTimer(now);
        publishSleep();
    }

    private long currentChapter() {
        return session.getPlayer() == speechPlayer ? speechPlayer.chapter() : Math.max(0, sessionPlayer.chapterIndex());
    }

    private void retargetSleep() {
        if (sleepChapter >= 0) sleepChapter = currentChapter();
        publishSleep();
    }

    private void clearSleepTimer() {
        sleepDeadline = sleepChapter = -1;
        stopShakeListening();
        Player active = session.getPlayer();
        if (active.isCommandAvailable(Player.COMMAND_SET_VOLUME)) active.setVolume(1f);
    }

    private void publishSleep() {
        try {
            long remaining = sleepDeadline < 0 ? -1 : Math.max(0, sleepDeadline - android.os.SystemClock.elapsedRealtime());
            shownSleepMinute = remaining < 0 ? -1 : (remaining + 59_999) / 60_000;
            JSONObject state = new JSONObject().put("speech", session.getPlayer() == speechPlayer)
                .put("remaining", remaining < 0 ? JSONObject.NULL : remaining)
                .put("chapter", sleepChapter < 0 ? JSONObject.NULL : sleepChapter);
            stateListener.accept(new JSONObject().put("sleep", state).toString());
        } catch (org.json.JSONException error) { Log.e("Bokheim", "Could not report sleep timer", error); }
    }

    private void expireSleep() {
        session.getPlayer().pause();
        clearSleepTimer();
        publishSleep();
    }

    // The same timer runs for both sources, including with the activity asleep.
    void updateSleepTimer(long now) {
        if (sleepDeadline < 0 && sleepChapter < 0) return;
        Player active = session.getPlayer();
        double remaining = sleepDeadline >= 0 ? sleepDeadline - now
            : active == speechPlayer ? (speechPlayer.chapter() > sleepChapter ? 0 : Double.POSITIVE_INFINITY)
            : sessionPlayer.remainingInChapter((int) sleepChapter) / (double) active.getPlaybackParameters().speed;
        if (remaining <= 0) expireSleep();
        else if (active.isCommandAvailable(Player.COMMAND_SET_VOLUME)) active.setVolume((float) Math.min(1.0, remaining / 30_000.0));
        if (sleepDeadline >= 0 && (long) Math.ceil(remaining / 60_000.0) != shownSleepMinute) publishSleep();
    }

    private void scheduleTick() {
        MAIN.removeCallbacks(tick);
        if (!releasing && (bookId != 0 || sleepDeadline >= 0 || sleepChapter >= 0)) MAIN.postDelayed(tick, 250);
    }

    private final Runnable tick = new Runnable() {
        @Override public void run() { updateSleepTimer(android.os.SystemClock.elapsedRealtime()); sessionPlayer.refresh(); publish(false, null); scheduleTick(); }
    };

    private void publish(boolean released, String error) { publish(released, error, false); }

    private void publishFailure(boolean released, Throwable error) {
        publish(released, error.toString(), false, FailureDetails.classify(error));
    }

    private void publish(boolean released, String error, boolean force) {
        publish(released, error, force, null);
    }

    private void publish(boolean released, String error, boolean force, String failure) {
        if (bookId == 0 || releasing) return;
        try {
            // The 250 ms position update contains primitive fields. Reuse its writer rather
            // than creating a JSONObject, map entries and boxed numbers on every tick.
            playbackState.setLength(0);
            playbackState.append("{\"id\":").append(bookId).append(",\"sequence\":").append(sequence)
                .append(",\"position\":").append(Math.max(0, player.getCurrentPosition()))
                .append(",\"playing\":").append(!released && player.isPlaying())
                .append(",\"requested\":").append(!released && player.getPlayWhenReady()
                    && player.getPlaybackState() != Player.STATE_ENDED && player.getPlayerError() == null)
                .append(",\"buffering\":").append(!released && player.getPlayWhenReady()
                    && player.getPlaybackState() == Player.STATE_BUFFERING
                    && player.getPlaybackSuppressionReason() == Player.PLAYBACK_SUPPRESSION_REASON_NONE)
                .append(",\"ready\":").append(player.getPlaybackState() == Player.STATE_READY || player.getPlaybackState() == Player.STATE_ENDED)
                .append(",\"ended\":").append(player.getPlaybackState() == Player.STATE_ENDED)
                .append(",\"released\":").append(released).append(",\"speed\":").append(player.getPlaybackParameters().speed)
                .append(",\"force\":").append(force);
            if (error != null) playbackState.append(",\"error\":").append(JSONObject.quote(error));
            if (failure != null) playbackState.append(",\"failure\":").append(JSONObject.quote(failure));
            playbackState.append('}');
            stateListener.accept(playbackState.toString());
        } catch (Exception errorReporting) { Log.e("Bokheim", "Could not report playback state", errorReporting); }
    }

    private static void reportFailure(long id, Throwable error) {
        try { stateListener.accept(FailureDetails.put(new JSONObject().put("id", id).put("released", true), "error", error).toString()); }
        catch (org.json.JSONException reporting) { Log.e("Bokheim", "Could not report audio error", reporting); }
    }

    private static void commandFailed(JSONObject command, Throwable error) {
        if (command.optBoolean("speech")) {
            Log.e("Bokheim", "Could not control speech playback", error);
            SpeechPlayer.controlSender.test(command.optLong("id"), "stop");
        } else reportFailure(command.optLong("id"), error);
    }

    private static void reportFailure(long id, String error) {
        try { stateListener.accept(new JSONObject().put("id", id).put("released", true).put("error", error).toString()); }
        catch (Exception errorReporting) { Log.e("Bokheim", "Could not report audio error", errorReporting); }
    }

    private void releasePlayback() {
        if (releasing) return;
        publish(true, null);
        clearSleepTimer();
        publishSleep();
        releasing = true;
        if (instance == this) instance = null;
        MAIN.removeCallbacks(tick);
        stopShakeListening();
        unregisterReceiver(noisy);
        if (session != null) session.release();
        if (speechPlayer != null) speechPlayer.release();
        if (sessionPlayer != null) sessionPlayer.release();
        else if (player != null) player.release();
        if (wakeLock.isHeld()) wakeLock.release();
        audio.abandonAudioFocusRequest(focus);
        stopForeground(STOP_FOREGROUND_REMOVE);
    }

    @Override public void onDestroy() {
        releasePlayback();
        super.onDestroy();
    }
}
