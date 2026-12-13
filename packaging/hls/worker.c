/* SPDX-License-Identifier: Apache-2.0 */
#include <gst/gst.h>
#include <glib/gstdio.h>
#include <stdio.h>
#include <string.h>

typedef struct {
    GstElement *pipeline;
    GstElement *sink;
    GstElement *video;
    GstElement *audio;
    GstPad *fallback_audio;
    guint64 requested_audio;
    guint64 audio_track;
    gboolean saw_audio;
    GMutex lock;
    guint32 seek_seqnum;
    gboolean target_segment;
    GstClockTime first_video;
} Conversion;

static gboolean has_element(const gchar *name) {
    GstElementFactory *factory = gst_element_factory_find(name);
    if (!factory)
        return FALSE;
    gst_object_unref(factory);
    return TRUE;
}

static gboolean check_runtime(void) {
    const gchar *required[] = {
        "souphttpsrc", "matroskademux", "queue", "identity", "h264parse", "h265parse", "h265timestamper", "aacparse",
        "hlssink2", "mpegtsmux", "splitmuxsink", "audioconvert", "audioresample",
        "ac3parse", "avdec_ac3", "avdec_eac3", "avenc_aac", "webvttenc", "ssaparse", "filesink",
    };
    for (guint i = 0; i < G_N_ELEMENTS(required); ++i) {
        if (!has_element(required[i])) {
            g_printerr("missing GStreamer element: %s\n", required[i]);
            return FALSE;
        }
    }
    return TRUE;
}

static GstPadProbeReturn observe_video(GstPad *pad, GstPadProbeInfo *info, gpointer user_data) {
    (void)pad;
    Conversion *conversion = user_data;
    g_mutex_lock(&conversion->lock);
    if (GST_PAD_PROBE_INFO_TYPE(info) & GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM) {
        GstEvent *event = GST_PAD_PROBE_INFO_EVENT(info);
        if (GST_EVENT_TYPE(event) == GST_EVENT_SEGMENT) {
            conversion->target_segment = conversion->seek_seqnum == GST_SEQNUM_INVALID ||
                gst_event_get_seqnum(event) == conversion->seek_seqnum;
        }
    } else if (conversion->target_segment && !GST_CLOCK_TIME_IS_VALID(conversion->first_video)) {
        GstBuffer *buffer = GST_PAD_PROBE_INFO_BUFFER(info);
        if (GST_BUFFER_PTS_IS_VALID(buffer) && !GST_BUFFER_FLAG_IS_SET(buffer, GST_BUFFER_FLAG_DELTA_UNIT))
            conversion->first_video = GST_BUFFER_PTS(buffer);
    }
    g_mutex_unlock(&conversion->lock);
    return GST_PAD_PROBE_OK;
}

static gboolean link_branch(GstElement *branch, GstPad *source) {
    GstPad *sink = gst_element_get_static_pad(branch, "sink");
    GstPadLinkReturn result = gst_pad_link(source, sink);
    gst_object_unref(sink);
    return result == GST_PAD_LINK_OK;
}

static void unsupported(Conversion *conversion, const gchar *message) {
    GST_ELEMENT_ERROR(conversion->pipeline, STREAM, FORMAT, ("%s", message), (NULL));
}

// matroskademux sets the sticky stream ID before exposing its pad. The
// suffix is TrackNumber:TrackUID, independent of the demuxer's pad ordinal.
static guint64 track_number(GstPad *pad) {
    gchar *stream = gst_pad_get_stream_id(pad);
    if (!stream) return 0;
    const gchar *suffix = strrchr(stream, '/');
    suffix = suffix ? suffix + 1 : stream;
    gchar *end = NULL;
    guint64 number = g_ascii_strtoull(suffix, &end, 10);
    if (!end || end == suffix || *end != ':') number = 0;
    g_free(stream);
    return number;
}

static gboolean default_track(GstPad *pad) {
    GstEvent *event = gst_pad_get_sticky_event(pad, GST_EVENT_STREAM_START, 0);
    if (!event) return FALSE;
    GstStreamFlags flags = GST_STREAM_FLAG_NONE;
    gst_event_parse_stream_flags(event, &flags);
    gst_event_unref(event);
    return (flags & GST_STREAM_FLAG_SELECT) != 0;
}

static gchar *audio_description(const GstStructure *format) {
    gint mpeg_version = 0;
    const gboolean aac = gst_structure_has_name(format, "audio/mpeg") &&
        gst_structure_get_int(format, "mpegversion", &mpeg_version) && mpeg_version == 4;
    const gchar *decode = NULL;
    if (gst_structure_has_name(format, "audio/x-ac3"))
        decode = "ac3parse ! avdec_ac3";
    else if (gst_structure_has_name(format, "audio/x-eac3"))
        decode = "ac3parse ! avdec_eac3";
    else if (gst_structure_has_name(format, "audio/x-dts") &&
             has_element("dcaparse") && has_element("avdec_dca"))
        decode = "dcaparse ! avdec_dca";
    if (!aac && !decode) return NULL;
    return aac ?
        g_strdup("queue ! aacparse ! identity name=audio_pace ts-offset=-4000000000") :
        g_strdup_printf("queue ! %s ! audioconvert ! audioresample ! "
                        "audio/x-raw,channels=2,rate=48000 ! avenc_aac ! aacparse ! "
                        "identity name=audio_pace ts-offset=-4000000000", decode);
}

static void add_audio(Conversion *conversion, GstPad *pad, guint64 number, gchar *audio_pipeline) {
    GError *error = NULL;
    GstElement *branch = gst_parse_bin_from_description(audio_pipeline, TRUE, &error);
    g_free(audio_pipeline);
    if (!branch || error) {
        if (error) g_error_free(error);
        if (branch) gst_object_unref(branch);
        unsupported(conversion, "could not initialize audio");
        return;
    }
    gst_bin_add(GST_BIN(conversion->pipeline), branch);
    conversion->audio = branch;
    conversion->audio_track = number;
    if (!gst_element_link_pads(branch, "src", conversion->sink, "audio") ||
        !link_branch(branch, pad) || !gst_element_sync_state_with_parent(branch))
        unsupported(conversion, "could not link audio");
}


static void add_subtitle(Conversion *conversion, GstPad *pad, const GstStructure *format) {
    const gchar *parser;
    if (gst_structure_has_name(format, "text/x-raw"))
        parser = "";
    else if (gst_structure_has_name(format, "application/x-ass") ||
             gst_structure_has_name(format, "application/x-ssa"))
        parser = "ssaparse ! ";
    else
        return;
    guint64 number = track_number(pad);
    if (!number) return;
    gchar *description = g_strdup_printf(
        "queue ! %swebvttenc ! filesink location=subs-%" G_GUINT64_FORMAT
        ".vtt async=false sync=false buffer-mode=unbuffered", parser, number);
    GError *error = NULL;
    GstElement *branch = gst_parse_bin_from_description(description, TRUE, &error);
    g_free(description);
    if (!branch || error) {
        if (error) g_error_free(error);
        if (branch) gst_object_unref(branch);
        return;
    }
    gst_bin_add(GST_BIN(conversion->pipeline), branch);
    if (!link_branch(branch, pad) || !gst_element_sync_state_with_parent(branch)) {
        gst_element_set_state(branch, GST_STATE_NULL);
        gst_bin_remove(GST_BIN(conversion->pipeline), branch);
    }
}

static void connect_track(GstPad *pad, const GstStructure *format, Conversion *conversion) {
    const gchar *name = GST_PAD_NAME(pad);
    if (strcmp(name, "video_0") == 0) {
        const gchar *parser_name = NULL;
        if (gst_structure_has_name(format, "video/x-h264"))
            parser_name = "h264parse";
        else if (gst_structure_has_name(format, "video/x-h265"))
            parser_name = "h265parse";

        if (!parser_name) {
            unsupported(conversion, "video must use H.264 or HEVC");
            return;
        }
        // Package the compressed video for MPEG-TS. Keep the original video
        // bitstream, including its HDR metadata, through the parser.
        GstElement *parser = gst_element_factory_make(parser_name, NULL);
        g_object_set(parser, "config-interval", -1, NULL);
        GstElement *filter = gst_bin_get_by_name(GST_BIN(conversion->video), "video_type");
        GstCaps *packed = gst_caps_new_simple(
            strcmp(parser_name, "h265parse") == 0 ? "video/x-h265" : "video/x-h264",
            "stream-format", G_TYPE_STRING, "byte-stream", "alignment", G_TYPE_STRING, "au", NULL);
        g_object_set(filter, "caps", packed, NULL);
        gst_caps_unref(packed);
        gst_object_unref(filter);
        gst_bin_add(GST_BIN(conversion->pipeline), parser);
        GstPad *output = gst_element_get_static_pad(parser, "src");
        gst_pad_add_probe(output, GST_PAD_PROBE_TYPE_BUFFER | GST_PAD_PROBE_TYPE_EVENT_DOWNSTREAM,
                          observe_video, conversion, NULL);
        gst_object_unref(output);
        gboolean linked;
        if (strcmp(parser_name, "h265parse") == 0) {
            // HEVC in Matroska may omit the first decode timestamps of a GOP.
            // Reconstruct them before remuxing so the browser can decode B-frames.
            GstElement *timestamps = gst_element_factory_make("h265timestamper", NULL);
            gst_bin_add(GST_BIN(conversion->pipeline), timestamps);
            linked = gst_element_link_many(parser, timestamps, conversion->video, NULL) &&
                gst_element_sync_state_with_parent(timestamps);
        } else {
            linked = gst_element_link(parser, conversion->video);
        }
        if (!linked || !link_branch(parser, pad) || !gst_element_sync_state_with_parent(parser))
            unsupported(conversion, "could not link video parser");
        return;
    }
    if (g_str_has_prefix(name, "subtitle_")) {
        add_subtitle(conversion, pad, format);
    } else if (g_str_has_prefix(name, "audio_")) {
        conversion->saw_audio = TRUE;
        if (conversion->audio) return;
        guint64 number = track_number(pad);
        if (conversion->requested_audio && number != conversion->requested_audio) return;
        gchar *description = audio_description(format);
        if (!description) {
            if (conversion->requested_audio)
                unsupported(conversion, "the selected audio track is unsupported");
            return;
        }
        if (conversion->requested_audio || default_track(pad)) {
            add_audio(conversion, pad, number, description);
        } else {
            if (!conversion->fallback_audio) conversion->fallback_audio = gst_object_ref(pad);
            g_free(description);
        }
    }
}

static void add_stream(GstElement *demux, GstPad *pad, gpointer user_data) {
    (void)demux;
    GstCaps *caps = gst_pad_get_current_caps(pad);
    if (!caps) return;
    if (!gst_caps_is_empty(caps))
        connect_track(pad, gst_caps_get_structure(caps, 0), user_data);
    gst_caps_unref(caps);
}

static void check_tracks(GstElement *demux, gpointer user_data) {
    (void)demux;
    Conversion *conversion = user_data;
    if (!conversion->audio && conversion->fallback_audio) {
        GstPad *fallback = conversion->fallback_audio;
        GstCaps *caps = gst_pad_get_current_caps(fallback);
        gchar *description = caps ? audio_description(gst_caps_get_structure(caps, 0)) : NULL;
        if (caps) gst_caps_unref(caps);
        if (description) add_audio(conversion, fallback, track_number(fallback), description);
    }
    if (!conversion->audio && (conversion->saw_audio || conversion->requested_audio))
        unsupported(conversion, "no supported audio track was selected");
    GstPad *pad = gst_element_get_static_pad(conversion->video, "sink");
    if (!gst_pad_is_linked(pad))
        unsupported(conversion, "an H.264 or HEVC video track is required");
    gst_object_unref(pad);
}

static gint exit_for_error(GstMessage *message) {
    GError *error = NULL;
    gst_message_parse_error(message, &error, NULL);
    gint result = error->domain == GST_STREAM_ERROR && error->code == GST_STREAM_ERROR_FORMAT ? 3 : 1;
    g_printerr("%s\n", error->message);
    g_error_free(error);
    return result;
}

static gboolean write_timing(Conversion *conversion, gint64 duration) {
    g_mutex_lock(&conversion->lock);
    GstClockTime start = conversion->first_video;
    g_mutex_unlock(&conversion->lock);
    if (!GST_CLOCK_TIME_IS_VALID(start))
        return FALSE;
    gchar *audio = conversion->audio_track ?
        g_strdup_printf("\"%" G_GUINT64_FORMAT "\"", conversion->audio_track) : g_strdup("null");
    gchar *text = g_strdup_printf("{\"start_ms\":%" G_GUINT64_FORMAT ",\"duration_ms\":%" G_GINT64_FORMAT
                                 ",\"audio\":%s}\n", start / GST_MSECOND,
                                 duration > 0 ? duration / GST_MSECOND : 0, audio);
    g_free(audio);
    gboolean written = g_file_set_contents("timing.json", text, -1, NULL);
    g_free(text);
    return written;
}

// Calibrate a private pipeline clock for pacing only. Media timestamps and
// HLS segment durations still describe the source timeline.
static guint update_rate(GstClock *clock, guint previous) {
    gchar *text = NULL;
    if (!g_file_get_contents("rate", &text, NULL, NULL))
        return previous;
    gchar *end = NULL;
    guint64 rate = g_ascii_strtoull(text, &end, 10);
    if (end == text || *end != '\0' || rate < 50 || rate > 200)
        rate = previous;
    g_free(text);
    if (rate != previous) {
        GstClockTime external = gst_clock_get_time(clock);
        GstClockTime internal = gst_clock_get_internal_time(clock);
        gst_clock_set_calibration(clock, internal, external, rate, 100);
    }
    return (guint) rate;
}

static gint convert(const gchar *uri, gint64 start_ms, guint64 audio) {
    Conversion conversion = {0};
    conversion.requested_audio = audio;
    g_mutex_init(&conversion.lock);
    conversion.first_video = GST_CLOCK_TIME_NONE;
    conversion.pipeline = gst_pipeline_new(NULL);
    GstElement *source = gst_element_factory_make("souphttpsrc", NULL);
    GstElement *demux = gst_element_factory_make("matroskademux", NULL);
    g_object_set(source, "location", uri, "automatic-redirect", FALSE, "timeout", 30u, NULL);
    conversion.sink = gst_element_factory_make("hlssink2", NULL);
    g_object_set(conversion.sink, "location", "segment%05d.ts", "playlist-location", "index.m3u8",
                 "target-duration", 2u, "playlist-length", 15u, "max-files", 18u,
                 "send-keyframe-requests", FALSE, NULL);
    conversion.video = gst_parse_bin_from_description(
        "queue ! capsfilter name=video_type ! identity name=video_pace ts-offset=-4000000000", TRUE, NULL);
    gst_bin_add_many(GST_BIN(conversion.pipeline), source, demux, conversion.video, conversion.sink, NULL);
    g_signal_connect(demux, "pad-added", G_CALLBACK(add_stream), &conversion);
    g_signal_connect(demux, "no-more-pads", G_CALLBACK(check_tracks), &conversion);
    gint result = 1;
    GstBus *bus = gst_element_get_bus(conversion.pipeline);
    GstClock *clock = g_object_new(GST_TYPE_SYSTEM_CLOCK, NULL);
    gst_pipeline_use_clock(GST_PIPELINE(conversion.pipeline), clock);
    if (!gst_element_link(source, demux) ||
        !gst_element_link_pads(conversion.video, "src", conversion.sink, "video"))
        goto done;
    gst_element_set_state(conversion.pipeline, GST_STATE_PAUSED);
    GstStateChangeReturn preroll = gst_element_get_state(conversion.pipeline, NULL, NULL, 35 * GST_SECOND);
    if (preroll != GST_STATE_CHANGE_SUCCESS) {
        g_printerr("could not preroll the source (%d)\n", preroll);
        goto done;
    }
    gint64 duration = -1;
    gst_element_query_duration(conversion.pipeline, GST_FORMAT_TIME, &duration);
    if (start_ms > 0) {
        gint64 requested = start_ms * GST_MSECOND;
        if (duration > 0) requested = MIN(requested, MAX(0, duration - 250 * GST_MSECOND));
        GstEvent *seek = gst_event_new_seek(1.0, GST_FORMAT_TIME,
            GST_SEEK_FLAG_FLUSH | GST_SEEK_FLAG_KEY_UNIT | GST_SEEK_FLAG_SNAP_BEFORE,
            GST_SEEK_TYPE_SET, requested, GST_SEEK_TYPE_NONE, GST_CLOCK_TIME_NONE);
        g_mutex_lock(&conversion.lock);
        conversion.seek_seqnum = gst_event_get_seqnum(seek);
        conversion.target_segment = FALSE;
        conversion.first_video = GST_CLOCK_TIME_NONE;
        g_mutex_unlock(&conversion.lock);
        if (!gst_element_send_event(conversion.pipeline, seek)) {
            result = 4;
            goto done;
        }
    }
    // A clock-synchronized identity acts as a live element at preroll.
    // Instead turn pacing on only after demux and the initial seek are ready.
    GstElement *pace = gst_bin_get_by_name(GST_BIN(conversion.video), "video_pace");
    g_object_set(pace, "sync", TRUE, NULL);
    gst_object_unref(pace);
    if (conversion.audio) {
        pace = gst_bin_get_by_name(GST_BIN(conversion.audio), "audio_pace");
        g_object_set(pace, "sync", TRUE, NULL);
        gst_object_unref(pace);
    }
    guint rate = update_rate(clock, 100);
    gst_element_set_state(conversion.pipeline, GST_STATE_PLAYING);
    gboolean timing_written = FALSE;
    for (;;) {
        GstMessage *message = gst_bus_timed_pop_filtered(bus, 100 * GST_MSECOND,
                                                         GST_MESSAGE_ERROR | GST_MESSAGE_EOS);
        rate = update_rate(clock, rate);
        if (!timing_written)
            timing_written = write_timing(&conversion, duration);
        if (message) {
            result = GST_MESSAGE_TYPE(message) == GST_MESSAGE_EOS && timing_written ? 0 :
                GST_MESSAGE_TYPE(message) == GST_MESSAGE_ERROR ? exit_for_error(message) : 1;
            gst_message_unref(message);
            break;
        }
    }
done:
    if (result != 0) {
        GstMessage *message = gst_bus_pop_filtered(bus, GST_MESSAGE_ERROR);
        if (message) {
            result = exit_for_error(message);
            gst_message_unref(message);
        }
    }
    gst_element_set_state(conversion.pipeline, GST_STATE_NULL);
    gst_object_unref(bus);
    gst_object_unref(clock);
    gst_object_unref(conversion.pipeline);
    if (conversion.fallback_audio) gst_object_unref(conversion.fallback_audio);
    g_mutex_clear(&conversion.lock);
    return result;
}

int main(int argc, char **argv) {
    gst_init(NULL, NULL);
    if (argc == 2 && strcmp(argv[1], "--check") == 0)
        return check_runtime() ? 0 : 1;
    if ((argc != 3 && argc != 5) || !g_str_has_prefix(argv[1], "http://127.0.0.1:"))
        return 2;
    gchar *end = NULL;
    gint64 start_ms = g_ascii_strtoll(argv[2], &end, 10);
    if (!end || *end != '\0' || end == argv[2] || start_ms < 0 ||
        start_ms > G_MAXINT64 / GST_MSECOND)
        return 2;
    guint64 audio = 0;
    if (argc == 5) {
        if (strcmp(argv[3], "--audio") != 0) return 2;
        audio = g_ascii_strtoull(argv[4], &end, 10);
        if (!audio || !end || *end != '\0') return 2;
    }
    if (!check_runtime()) return 2;
    // The daemon times the conversion from here: gst_init may have spent
    // minutes scanning plugins.
    g_file_set_contents("loaded", "", 0, NULL);
    return convert(argv[1], start_ms, audio);
}
