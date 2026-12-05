package se.bokheim.reader.gpui;

import static org.junit.Assert.*;
import static org.robolectric.Shadows.shadowOf;
import android.app.Notification;
import android.app.NotificationManager;
import android.content.Intent;
import android.media.AudioManager;
import androidx.media3.common.Player;
import androidx.media3.session.MediaSession;
import android.os.Looper;
import android.os.PowerManager;
import java.time.Duration;
import java.util.ArrayList;
import java.util.List;
import org.junit.After;
import org.junit.Before;
import org.junit.Test;
import org.junit.runner.RunWith;
import org.robolectric.Robolectric;
import org.robolectric.RobolectricTestRunner;
import org.robolectric.android.controller.ServiceController;
import org.robolectric.annotation.Config;
import org.robolectric.annotation.LooperMode;

@RunWith(RobolectricTestRunner.class)
@Config(sdk = 28)
@LooperMode(LooperMode.Mode.PAUSED)
public class SpeechPlaybackTest {
    private ServiceController<PlaybackService> controller;
    private PlaybackService service;
    private MediaSession session;
    private SpeechPlayer controls;
    private PowerManager.WakeLock wake;
    private final List<String> commands = new ArrayList<>();
    private boolean paused, stopped;

    @Before public void setup() throws Exception {
        paused = stopped = false;
        SpeechPlayer.stateProvider = id -> stopped ? "" : "{\"id\":" + id + ",\"title\":\"An English book\",\"paused\":" + paused + ",\"preparing\":false,\"rate\":1.25}";
        SpeechPlayer.controlSender = (id, action) -> {
            if (stopped) return false;
            commands.add(action);
            if (action.equals("pause")) paused = true;
            if (action.equals("resume")) paused = false;
            if (action.equals("stop")) stopped = true;
            return true;
        };
        controller = Robolectric.buildService(PlaybackService.class).create();
        service = controller.get();
        java.lang.reflect.Field field = PlaybackService.class.getDeclaredField("session");
        field.setAccessible(true);
        session = (MediaSession) field.get(service);
        field = PlaybackService.class.getDeclaredField("speechPlayer");
        field.setAccessible(true);
        controls = (SpeechPlayer) field.get(service);
        field = PlaybackService.class.getDeclaredField("wakeLock");
        field.setAccessible(true);
        wake = (PowerManager.WakeLock) field.get(service);
    }

    private void begin(long id) {
        PlaybackService.dispatch(service, "{\"command\":\"start\",\"id\":" + id + "}", true);
        shadowOf(Looper.getMainLooper()).idle();
    }

    private Notification notification() {
        List<Notification> notifications = shadowOf(service.getSystemService(NotificationManager.class)).getAllNotifications();
        assertEquals(1, notifications.size());
        return notifications.get(0);
    }

    @After public void teardown() { controller.destroy(); }

    @Test public void activeNarrationHasForegroundNotificationAndMediaSession() {
        begin(12);
        assertFalse(session.getPlayer().getCurrentTimeline().isEmpty());
        assertTrue(wake.isHeld());
        Notification notification = shadowOf(service).getLastForegroundNotification();
        assertEquals("An English book", notification.extras.getString(Notification.EXTRA_TITLE));
        assertNotNull(notification.extras.getParcelable(Notification.EXTRA_MEDIA_SESSION));
        assertEquals(3, notification.actions.length);
    }

    @Test public void titleAuthorChapterAndArtworkArePublishedWithoutAStopButton() throws Exception {
        android.graphics.Bitmap image = android.graphics.Bitmap.createBitmap(2, 2, android.graphics.Bitmap.Config.ARGB_8888);
        java.io.ByteArrayOutputStream output = new java.io.ByteArrayOutputStream();
        image.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, output);
        String cover = android.util.Base64.encodeToString(output.toByteArray(), android.util.Base64.NO_WRAP);
        String state = new org.json.JSONObject().put("title", "Book").put("author", "Author").put("chapter", "Chapter 4 · Martha")
            .put("coverBase64", cover).put("paused", false).toString();
        SpeechPlayer.stateProvider = id -> state;
        begin(12);
        assertEquals("Author", controls.getMediaMetadata().subtitle.toString());
        assertEquals("Chapter 4 · Martha", controls.getMediaMetadata().description.toString());
        assertArrayEquals(output.toByteArray(), controls.getMediaMetadata().artworkData);
        assertFalse(controls.isCurrentMediaItemSeekable());
    }

    @Test public void systemMediaButtonsPauseResumeAndChangeReadingItems() {
        begin(12);
        // Exercise the same Media3 player used by the session; device validation
        // covers platform media-button and controller delivery.
        controls.pause();
        shadowOf(Looper.getMainLooper()).idle();
        assertTrue(paused);
        assertFalse(wake.isHeld());
        assertEquals("Play", notification().actions[1].title);
        controls.play();
        controls.seekBack();
        controls.seekForward();
        shadowOf(Looper.getMainLooper()).idle();
        assertFalse(paused);
        assertTrue(wake.isHeld());
        assertTrue(commands.containsAll(java.util.Arrays.asList("pause", "resume", "back", "forward")));
    }

    @Test public void stopRemovesNotificationAndReleasesBackgroundResources() {
        begin(12);
        controls.stop();
        shadowOf(Looper.getMainLooper()).idle();
        assertTrue(stopped);
        assertFalse(wake.isHeld());
        assertTrue(session.getPlayer().getCurrentTimeline().isEmpty());
        assertEquals(0, shadowOf(service.getSystemService(NotificationManager.class)).getAllNotifications().size());
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(300));
    }

    @Test public void systemStopEndsNarration() {
        begin(12);
        session.getPlayer().stop();
        shadowOf(Looper.getMainLooper()).idle();
        assertTrue(stopped);
        assertTrue(session.getPlayer().getCurrentTimeline().isEmpty());
        assertFalse(wake.isHeld());
    }

    @Test public void systemTogglePausesAndResumesPreparingAudio() {
        SpeechPlayer.stateProvider = id -> "{\"title\":\"Book\",\"paused\":" + paused + ",\"preparing\":true}";
        begin(12);
        assertEquals(Player.STATE_BUFFERING, controls.getPlaybackState());
        controls.setPlayWhenReady(!controls.getPlayWhenReady());
        assertTrue(paused);
        controls.setPlayWhenReady(!controls.getPlayWhenReady());
        assertFalse(paused);
    }

    @Test public void headphoneDisconnectionPausesWithoutLosingTheNotification() {
        begin(12);
        service.sendBroadcast(new Intent(AudioManager.ACTION_AUDIO_BECOMING_NOISY));
        shadowOf(Looper.getMainLooper()).idle();
        assertTrue(paused);
        assertFalse(session.getPlayer().getCurrentTimeline().isEmpty());
        assertNotNull(notification());
    }

    @Test public void losingAudioFocusPausesSpeechAndReleasesTheWakeLock() {
        begin(12);
        service.focusChanged(AudioManager.AUDIOFOCUS_LOSS_TRANSIENT);
        shadowOf(Looper.getMainLooper()).idle();
        assertTrue(paused);
        assertFalse(wake.isHeld());
        assertTrue(commands.contains("pause"));
    }

    @Test public void deniedResumeKeepsTheNotificationPaused() {
        begin(12);
        controls.pause();
        shadowOf(Looper.getMainLooper()).idle();
        shadowOf(service.getSystemService(AudioManager.class)).setNextFocusRequestResponse(AudioManager.AUDIOFOCUS_REQUEST_FAILED);
        controls.play();
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(300));
        assertTrue(paused);
        assertFalse(wake.isHeld());
        assertEquals("Play", notification().actions[1].title);
    }

    @Test public void staleNotificationCannotControlAReplacementNarration() {
        begin(12);
        service.onStartCommand(new Intent(service, PlaybackService.class).setAction("stop").putExtra("id", 9), 0, 1);
        assertFalse(stopped);
        assertFalse(session.getPlayer().getCurrentTimeline().isEmpty());
    }

    @Test public void coldNotificationCannotStartNarrationOrAcceptAFilePath() {
        service.onStartCommand(new Intent(service, PlaybackService.class).setAction("resume").putExtra("id", 12).putExtra("path", "/private/file"), 0, 1);
        assertTrue(commands.isEmpty());
        assertTrue(session.getPlayer().getCurrentTimeline().isEmpty());
        assertFalse(wake.isHeld());
    }

    @Test public void expiredNativeSessionIsRemovedByStopSignal() {
        begin(12);
        stopped = true;
        PlaybackService.dispatch(service, "{\"command\":\"stop\",\"id\":12}", true);
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(300));
        assertTrue(session.getPlayer().getCurrentTimeline().isEmpty());
        assertFalse(wake.isHeld());
    }

    @Test public void stateChangesUpdateNotificationsWithoutPeriodicPolling() {
        java.util.concurrent.atomic.AtomicInteger reads = new java.util.concurrent.atomic.AtomicInteger();
        java.util.function.LongFunction<String> state = SpeechPlayer.stateProvider;
        SpeechPlayer.stateProvider = id -> { reads.incrementAndGet(); return state.apply(id); };
        begin(12);
        int initial = reads.get();
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMinutes(1));
        assertEquals(initial, reads.get());
        paused = true; // A reader-side change, without a notification command.
        PlaybackService.dispatch(service, "{\"command\":\"update\",\"id\":12}", true);
        shadowOf(Looper.getMainLooper()).idle();
        assertEquals(initial + 1, reads.get());
        assertFalse(wake.isHeld());
        assertEquals("Play", notification().actions[1].title);
        shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMinutes(1));
        assertEquals(initial + 1, reads.get());
    }

    @Test public void staleStateSignalsCannotChangeTheCurrentSession() {
        begin(12);
        paused = true;
        PlaybackService.dispatch(service, "{\"command\":\"update\",\"id\":9}", true);
        shadowOf(Looper.getMainLooper()).idle();
        assertFalse(session.getPlayer().getCurrentTimeline().isEmpty());
        assertTrue(wake.isHeld());
        assertEquals("Pause", notification().actions[1].title);
    }
}
