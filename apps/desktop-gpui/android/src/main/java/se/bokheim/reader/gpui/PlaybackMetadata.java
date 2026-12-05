package se.bokheim.reader.gpui;

import android.util.Base64;
import androidx.media3.common.MediaMetadata;
import org.json.JSONException;
import org.json.JSONObject;

/** Metadata and artwork use the same in-process contract for every playback source. */
@androidx.annotation.OptIn(markerClass = androidx.media3.common.util.UnstableApi.class)
final class PlaybackMetadata {
    static MediaMetadata book(JSONObject data) throws JSONException {
        return new MediaMetadata.Builder().setTitle(data.getString("title"))
            .setArtist(data.isNull("author") ? "" : data.optString("author"))
            .setArtworkData(artwork(data), MediaMetadata.PICTURE_TYPE_FRONT_COVER).build();
    }

    static MediaMetadata chapter(MediaMetadata book, String chapter) {
        String author = book.artist == null ? "" : book.artist.toString();
        String credit = author.isEmpty() ? chapter : chapter.isEmpty() ? author : author + " · " + chapter;
        return book.buildUpon().setArtist(credit).setSubtitle(author).setDescription(chapter).setAlbumTitle(chapter).build();
    }

    static byte[] artwork(JSONObject data) {
        String encoded = data.optString("coverBase64", "");
        if (encoded.isEmpty() || encoded.length() > ((256 * 1024 + 2) / 3) * 4) return null;
        try {
            byte[] bytes = Base64.decode(encoded, Base64.NO_WRAP);
            return bytes.length <= 256 * 1024 ? bytes : null;
        } catch (IllegalArgumentException error) { return null; }
    }

    private PlaybackMetadata() {}
}
