/* A small door to FFmpeg's AAC decoder.
 *
 * The iPad sends sound as AAC-ELD, which Windows cannot decode. FFmpeg can. This file and
 * the parts of FFmpeg that it needs become one library, dimenshare-aac.dll; see Dockerfile.
 *
 * Rust only sees the four functions below. The layout of FFmpeg's structures, which differs
 * from version to version, stays in here.
 */

#include <stdint.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/log.h>
#include <libavutil/mem.h>

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT
#endif

/* Everything AirPlay sends has this rate. */
#define SAMPLE_RATE 44100
/* A packet comes in one UDP datagram, so it cannot be longer. */
#define MAX_PACKET 65536
#define MAX_CONFIG 64

typedef struct Decoder {
    AVCodecContext *context;
    AVPacket *packet;
    AVFrame *frame;
} Decoder;

/* Accepts NULL. */
EXPORT void dimenshare_aac_close(Decoder *decoder)
{
    if (!decoder)
        return;
    avcodec_free_context(&decoder->context);
    av_packet_free(&decoder->packet);
    av_frame_free(&decoder->frame);
    av_free(decoder);
}

/* `config` is an AudioSpecificConfig from MPEG-4 Part 3. Returns NULL on failure. */
EXPORT Decoder *dimenshare_aac_open(const uint8_t *config, int length)
{
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_AAC);
    Decoder *decoder;

    if (!codec || !config || length <= 0 || length > MAX_CONFIG)
        return NULL;
    av_log_set_level(AV_LOG_QUIET);
    decoder = av_mallocz(sizeof(*decoder));
    if (!decoder)
        return NULL;
    decoder->context = avcodec_alloc_context3(codec);
    decoder->packet = av_packet_alloc();
    decoder->frame = av_frame_alloc();
    if (!decoder->context || !decoder->packet || !decoder->frame)
        goto fail;

    /* Freed together with the context. */
    decoder->context->extradata = av_mallocz((size_t)length + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!decoder->context->extradata)
        goto fail;
    memcpy(decoder->context->extradata, config, (size_t)length);
    decoder->context->extradata_size = length;
    /* Normally a file says this. FFmpeg does not take it from `config`. */
    decoder->context->sample_rate = SAMPLE_RATE;
    av_channel_layout_default(&decoder->context->ch_layout, 2);
    decoder->context->thread_count = 1;
    if (avcodec_open2(decoder->context, codec, NULL) < 0)
        goto fail;
    return decoder;

fail:
    dimenshare_aac_close(decoder);
    return NULL;
}

/* Decodes one packet into `output`, which has room for `capacity` pairs of left and right.
 * Returns the number of pairs, or a negative number if the packet is damaged. */
EXPORT int dimenshare_aac_decode(Decoder *decoder, const uint8_t *data, int length,
                                 float *output, int capacity)
{
    int result, pairs = 0;

    if (!decoder || !data || !output || length <= 0 || length > MAX_PACKET || capacity < 0)
        return AVERROR(EINVAL);
    /* Copies the packet, because the decoder may read a few bytes past its end. */
    result = av_new_packet(decoder->packet, length);
    if (result < 0)
        return result;
    memcpy(decoder->packet->data, data, (size_t)length);
    result = avcodec_send_packet(decoder->context, decoder->packet);
    av_packet_unref(decoder->packet);
    if (result < 0)
        return result;

    while ((result = avcodec_receive_frame(decoder->context, decoder->frame)) >= 0) {
        const AVFrame *frame = decoder->frame;
        const int channels = frame->ch_layout.nb_channels;
        const float *left, *right;

        if (frame->format != AV_SAMPLE_FMT_FLTP || frame->sample_rate != SAMPLE_RATE ||
            channels < 1 || channels > 2 || frame->nb_samples > capacity - pairs) {
            av_frame_unref(decoder->frame);
            return AVERROR_INVALIDDATA;
        }
        left = (const float *)frame->extended_data[0];
        right = (const float *)frame->extended_data[channels - 1];
        for (int i = 0; i < frame->nb_samples; i++) {
            *output++ = left[i];
            *output++ = right[i];
        }
        pairs += frame->nb_samples;
        av_frame_unref(decoder->frame);
    }
    return result == AVERROR(EAGAIN) ? pairs : result;
}

/* FFmpeg's version, for the log. */
EXPORT const char *dimenshare_aac_version(void)
{
    return av_version_info();
}
