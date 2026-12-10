/* One 10-bit 4:2:0 frame in, one AV1 temporal unit out, with libaom. Called from src/encode.rs,
 * which checks the arguments first.
 *
 * The frame is BT.2020 non-constant-luminance Y'CbCr, PQ, limited range, with 16-bit samples.
 * It is encoded as a single key frame in libaom's all-intra mode at constant quality, and the
 * stream is tagged with that colour description. libaom picks the AV1 level from the frame size. */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "aom/aom_encoder.h"
#include "aom/aomcx.h"

int hdr_aom_encode(const uint16_t *y, const uint16_t *u, const uint16_t *v, int width,
                   int height, int cpu_used, int cq_level, int still_picture, uint8_t **out,
                   size_t *out_len, char *message, size_t message_size);
const char *hdr_aom_version(void);

struct output {
  uint8_t *data;
  size_t length;
  size_t capacity;
};

static int append(struct output *o, const void *data, size_t length) {
  if (o->length + length > o->capacity) {
    size_t capacity = o->capacity ? o->capacity : (size_t)1 << 16;
    while (capacity < o->length + length) capacity *= 2;
    uint8_t *grown = realloc(o->data, capacity);
    if (!grown) return -1;
    o->data = grown;
    o->capacity = capacity;
  }
  memcpy(o->data + o->length, data, length);
  o->length += length;
  return 0;
}

/* Collects what the encoder has ready. Returns the number of frame packets, or -1 without memory. */
static int drain(aom_codec_ctx_t *codec, struct output *o) {
  aom_codec_iter_t iter = NULL;
  const aom_codec_cx_pkt_t *packet;
  int frames = 0;
  while ((packet = aom_codec_get_cx_data(codec, &iter)) != NULL) {
    if (packet->kind != AOM_CODEC_CX_FRAME_PKT) continue;
    if (append(o, packet->data.frame.buf, packet->data.frame.sz)) return -1;
    frames++;
  }
  return frames;
}

int hdr_aom_encode(const uint16_t *y, const uint16_t *u, const uint16_t *v, int width,
                   int height, int cpu_used, int cq_level, int still_picture, uint8_t **out,
                   size_t *out_len, char *message, size_t message_size) {
  aom_codec_iface_t *iface = aom_codec_av1_cx();
  aom_codec_enc_cfg_t cfg;
  aom_codec_ctx_t codec;
  aom_codec_err_t status;
  struct output o = { NULL, 0, 0 };
  const char *what = NULL;
  *out = NULL;
  *out_len = 0;

  status = aom_codec_enc_config_default(iface, &cfg, AOM_USAGE_ALL_INTRA);
  if (status != AOM_CODEC_OK) {
    snprintf(message, message_size, "default configuration: %s", aom_codec_err_to_string(status));
    return -1;
  }
  cfg.g_profile = 0; /* Main: 8- or 10-bit 4:2:0 */
  cfg.g_bit_depth = AOM_BITS_10;
  cfg.g_input_bit_depth = 10;
  cfg.g_w = (unsigned)width;
  cfg.g_h = (unsigned)height;
  cfg.g_threads = 1;
  cfg.g_lag_in_frames = 0;
  /* One frame: libaom marks the stream as a still picture with the reduced sequence header,
   * unless video mode is forced below. */
  cfg.g_limit = 1;
  cfg.g_timebase.num = 1;
  cfg.g_timebase.den = 30;
  cfg.g_pass = AOM_RC_ONE_PASS;
  cfg.kf_mode = AOM_KF_DISABLED;
  cfg.kf_min_dist = 0;
  cfg.kf_max_dist = 0;
  cfg.rc_end_usage = AOM_Q; /* constant quality: cq_level */
  cfg.monochrome = 0;
  cfg.full_still_picture_hdr = 0;
  cfg.save_as_annexb = 0;

  status = aom_codec_enc_init(&codec, iface, &cfg, AOM_CODEC_USE_HIGHBITDEPTH);
  if (status != AOM_CODEC_OK) {
    snprintf(message, message_size, "initialisation: %s", aom_codec_err_to_string(status));
    return -1;
  }

#define CONTROL(id, value)                                         \
  if (status == AOM_CODEC_OK) {                                    \
    status = aom_codec_control(&codec, id, value);                 \
    if (status != AOM_CODEC_OK) what = #id;                        \
  }
  CONTROL(AOME_SET_CPUUSED, cpu_used);
  CONTROL(AOME_SET_CQ_LEVEL, (unsigned)cq_level);
  CONTROL(AV1E_SET_COLOR_PRIMARIES, AOM_CICP_CP_BT_2020);            /* 9 */
  CONTROL(AV1E_SET_TRANSFER_CHARACTERISTICS, AOM_CICP_TC_SMPTE_2084); /* 16 */
  CONTROL(AV1E_SET_MATRIX_COEFFICIENTS, AOM_CICP_MC_BT_2020_NCL);     /* 9 */
  CONTROL(AV1E_SET_COLOR_RANGE, AOM_CR_STUDIO_RANGE);
  if (!still_picture) CONTROL(AV1E_SET_FORCE_VIDEO_MODE, 1u);
#undef CONTROL
  if (status != AOM_CODEC_OK) {
    snprintf(message, message_size, "%s: %s", what, aom_codec_err_to_string(status));
    aom_codec_destroy(&codec);
    return -1;
  }

  /* The image descriptor is filled in for a dummy buffer, then pointed at the caller's planes. */
  aom_image_t image;
  if (!aom_img_wrap(&image, AOM_IMG_FMT_I42016, (unsigned)width, (unsigned)height, 1,
                    (unsigned char *)y)) {
    snprintf(message, message_size, "the frame description was refused");
    aom_codec_destroy(&codec);
    return -1;
  }
  image.bit_depth = 10;
  image.planes[AOM_PLANE_Y] = (unsigned char *)y;
  image.planes[AOM_PLANE_U] = (unsigned char *)u;
  image.planes[AOM_PLANE_V] = (unsigned char *)v;
  image.stride[AOM_PLANE_Y] = width * 2; /* in bytes */
  image.stride[AOM_PLANE_U] = (width / 2) * 2;
  image.stride[AOM_PLANE_V] = (width / 2) * 2;

  int frames = 0, more = 0;
  status = aom_codec_encode(&codec, &image, 0, 1, AOM_EFLAG_FORCE_KF);
  /* Collect, then flush until a flush gives nothing more. */
  for (int flushing = 0; status == AOM_CODEC_OK; flushing = 1) {
    more = drain(&codec, &o);
    if (more < 0) break;
    frames += more;
    if (flushing && more == 0) break;
    status = aom_codec_encode(&codec, NULL, 0, 0, 0);
  }
  aom_codec_destroy(&codec);
  if (status != AOM_CODEC_OK) {
    snprintf(message, message_size, "encoding: %s", aom_codec_err_to_string(status));
    free(o.data);
    return -1;
  }
  if (more < 0) {
    snprintf(message, message_size, "out of memory collecting the output");
    free(o.data);
    return -1;
  }
  if (frames != 1 || o.length == 0) {
    snprintf(message, message_size, "expected one frame, got %d (%zu bytes)", frames, o.length);
    free(o.data);
    return -1;
  }
  *out = o.data;
  *out_len = o.length;
  return 0;
}

const char *hdr_aom_version(void) { return aom_codec_version_str(); }
