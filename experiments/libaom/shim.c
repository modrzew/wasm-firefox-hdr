// Minimal single-frame AV1 encoder shim around libaom for an Emscripten build.
// Input: 10-bit 4:2:0 planar, 16-bit little-endian samples, limited range.
// Output: one temporal unit of raw OBUs ("Section 5" low-overhead format).
//
// Exports (see build.sh for the EXPORTED_FUNCTIONS list):
//   int  hdr_aom_encode(y, u, v, w, h, cpu_used, cq_level, flags)
//   const uint8_t *hdr_aom_output(void)
//   size_t hdr_aom_output_len(void)
//   void hdr_aom_free_output(void)
//   const char *hdr_aom_error(void)
//   int  hdr_aom_set_option(name, value)   queue an aomenc-style key/value
//                                          (e.g. "tune","iq") for later encodes
//   void hdr_aom_clear_options(void)
//   const char *hdr_aom_version(void)
//   malloc / free
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <emscripten/emscripten.h>

#include "aom/aom_encoder.h"
#include "aom/aomcx.h"

#define HDR_FLAG_FULL_STILL_PICTURE_HDR 1 /* cfg.full_still_picture_hdr = 1 */
#define HDR_FLAG_FORCE_VIDEO_MODE 2       /* AV1E_SET_FORCE_VIDEO_MODE = 1 */

static uint8_t *g_out = NULL;
static size_t g_out_len = 0;
static size_t g_out_cap = 0;
static char g_err[512];

/* Optional extra settings, applied with aom_codec_set_option() after the fixed
 * controls. Names/values are the aomenc long option names without "--". */
#define HDR_MAX_OPTS 16
#define HDR_OPT_LEN 48
static char g_opt_name[HDR_MAX_OPTS][HDR_OPT_LEN];
static char g_opt_value[HDR_MAX_OPTS][HDR_OPT_LEN];
static int g_num_opts = 0;

static int fail(aom_codec_ctx_t *ctx, int have_ctx, int code, const char *what,
                aom_codec_err_t err) {
  const char *detail = have_ctx ? aom_codec_error_detail(ctx) : NULL;
  snprintf(g_err, sizeof(g_err), "%s: %s%s%s", what, aom_codec_err_to_string(err),
           detail ? " / " : "", detail ? detail : "");
  if (have_ctx) aom_codec_destroy(ctx);
  g_out_len = 0;
  return code;
}

static int append(const void *buf, size_t sz) {
  if (g_out_len + sz > g_out_cap) {
    size_t cap = g_out_cap ? g_out_cap : (size_t)1 << 16;
    while (cap < g_out_len + sz) cap *= 2;
    uint8_t *p = (uint8_t *)realloc(g_out, cap);
    if (!p) return -1;
    g_out = p;
    g_out_cap = cap;
  }
  memcpy(g_out + g_out_len, buf, sz);
  g_out_len += sz;
  return 0;
}

static int drain(aom_codec_ctx_t *ctx, int *frames) {
  aom_codec_iter_t iter = NULL;
  const aom_codec_cx_pkt_t *pkt;
  while ((pkt = aom_codec_get_cx_data(ctx, &iter)) != NULL) {
    if (pkt->kind == AOM_CODEC_CX_FRAME_PKT) {
      if (append(pkt->data.frame.buf, pkt->data.frame.sz)) return -1;
      (*frames)++;
    }
  }
  return 0;
}

#define CTRL(id, val)                                                  \
  do {                                                                 \
    aom_codec_err_t e_ = aom_codec_control(&ctx, id, val);             \
    if (e_ != AOM_CODEC_OK) return fail(&ctx, 1, -3, "control " #id, e_); \
  } while (0)

EMSCRIPTEN_KEEPALIVE
int hdr_aom_encode(const uint16_t *y, const uint16_t *u, const uint16_t *v, int w,
                   int h, int cpu_used, int cq_level, int flags) {
  aom_codec_iface_t *iface = aom_codec_av1_cx();
  aom_codec_enc_cfg_t cfg;
  aom_codec_ctx_t ctx;
  aom_codec_err_t err;

  g_out_len = 0;
  g_err[0] = 0;
  if (!y || !u || !v || w <= 0 || h <= 0) {
    snprintf(g_err, sizeof(g_err), "bad arguments");
    return -1;
  }

  err = aom_codec_enc_config_default(iface, &cfg, AOM_USAGE_ALL_INTRA);
  if (err != AOM_CODEC_OK) return fail(&ctx, 0, -2, "config_default", err);

  cfg.g_profile = 0; /* Main: 8/10-bit 4:2:0 */
  cfg.g_bit_depth = AOM_BITS_10;
  cfg.g_input_bit_depth = 10;
  cfg.g_w = (unsigned int)w;
  cfg.g_h = (unsigned int)h;
  cfg.g_threads = 1;
  cfg.g_lag_in_frames = 0;
  cfg.g_limit = 1; /* one frame: still_picture unless video mode is forced */
  cfg.g_timebase.num = 1;
  cfg.g_timebase.den = 30;
  cfg.g_pass = AOM_RC_ONE_PASS;
  cfg.kf_mode = AOM_KF_DISABLED; /* no automatic placement; forced below */
  cfg.kf_min_dist = 0;
  cfg.kf_max_dist = 0; /* every frame is a key frame */
  cfg.rc_end_usage = AOM_Q; /* constant quality, driven by cq_level */
  cfg.monochrome = 0;
  cfg.full_still_picture_hdr = (flags & HDR_FLAG_FULL_STILL_PICTURE_HDR) ? 1 : 0;
  cfg.save_as_annexb = 0;

  err = aom_codec_enc_init(&ctx, iface, &cfg, AOM_CODEC_USE_HIGHBITDEPTH);
  if (err != AOM_CODEC_OK) return fail(&ctx, 0, -2, "enc_init", err);

  CTRL(AOME_SET_CPUUSED, cpu_used);
  CTRL(AOME_SET_CQ_LEVEL, (unsigned int)cq_level);
  CTRL(AV1E_SET_COLOR_PRIMARIES, AOM_CICP_CP_BT_2020);            /* 9 */
  CTRL(AV1E_SET_TRANSFER_CHARACTERISTICS, AOM_CICP_TC_SMPTE_2084); /* 16 */
  CTRL(AV1E_SET_MATRIX_COEFFICIENTS, AOM_CICP_MC_BT_2020_NCL);     /* 9 */
  CTRL(AV1E_SET_COLOR_RANGE, AOM_CR_STUDIO_RANGE);                 /* 0 */
  if (flags & HDR_FLAG_FORCE_VIDEO_MODE) CTRL(AV1E_SET_FORCE_VIDEO_MODE, 1u);
  for (int i = 0; i < g_num_opts; i++) {
    err = aom_codec_set_option(&ctx, g_opt_name[i], g_opt_value[i]);
    if (err != AOM_CODEC_OK) {
      char what[2 * HDR_OPT_LEN + 16];
      snprintf(what, sizeof(what), "option %s=%s", g_opt_name[i], g_opt_value[i]);
      return fail(&ctx, 1, -3, what, err);
    }
  }

  aom_image_t img;
  /* Dummy non-NULL pointer: only used to fill in the descriptor; the plane
   * pointers and strides are overwritten with the caller's below. */
  if (!aom_img_wrap(&img, AOM_IMG_FMT_I42016, (unsigned int)w, (unsigned int)h, 1,
                    (unsigned char *)y)) {
    snprintf(g_err, sizeof(g_err), "aom_img_wrap failed");
    aom_codec_destroy(&ctx);
    return -4;
  }
  const int cw = (w + 1) >> 1;
  img.bit_depth = 10;
  img.planes[AOM_PLANE_Y] = (unsigned char *)y;
  img.planes[AOM_PLANE_U] = (unsigned char *)u;
  img.planes[AOM_PLANE_V] = (unsigned char *)v;
  img.stride[AOM_PLANE_Y] = w * 2; /* strides are in bytes */
  img.stride[AOM_PLANE_U] = cw * 2;
  img.stride[AOM_PLANE_V] = cw * 2;

  int frames = 0;
  err = aom_codec_encode(&ctx, &img, 0, 1, AOM_EFLAG_FORCE_KF);
  if (err != AOM_CODEC_OK) return fail(&ctx, 1, -5, "encode", err);
  if (drain(&ctx, &frames)) {
    snprintf(g_err, sizeof(g_err), "out of memory collecting output");
    aom_codec_destroy(&ctx);
    g_out_len = 0;
    return -6;
  }
  /* Flush until the encoder returns no more packets. */
  for (;;) {
    int before = frames;
    err = aom_codec_encode(&ctx, NULL, 0, 0, 0);
    if (err != AOM_CODEC_OK) return fail(&ctx, 1, -5, "flush", err);
    if (drain(&ctx, &frames)) {
      snprintf(g_err, sizeof(g_err), "out of memory collecting output");
      aom_codec_destroy(&ctx);
      g_out_len = 0;
      return -6;
    }
    if (frames == before) break;
  }

  err = aom_codec_destroy(&ctx);
  if (err != AOM_CODEC_OK) {
    snprintf(g_err, sizeof(g_err), "destroy: %s", aom_codec_err_to_string(err));
    g_out_len = 0;
    return -7;
  }
  if (frames != 1 || g_out_len == 0) {
    snprintf(g_err, sizeof(g_err), "expected 1 frame packet, got %d (%zu bytes)",
             frames, g_out_len);
    g_out_len = 0;
    return -8;
  }
  return 0;
}

EMSCRIPTEN_KEEPALIVE
int hdr_aom_set_option(const char *name, const char *value) {
  if (!name || !value || g_num_opts >= HDR_MAX_OPTS ||
      strlen(name) >= HDR_OPT_LEN || strlen(value) >= HDR_OPT_LEN)
    return -1;
  strcpy(g_opt_name[g_num_opts], name);
  strcpy(g_opt_value[g_num_opts], value);
  g_num_opts++;
  return 0;
}
EMSCRIPTEN_KEEPALIVE void hdr_aom_clear_options(void) { g_num_opts = 0; }

EMSCRIPTEN_KEEPALIVE const uint8_t *hdr_aom_output(void) { return g_out; }
EMSCRIPTEN_KEEPALIVE size_t hdr_aom_output_len(void) { return g_out_len; }
EMSCRIPTEN_KEEPALIVE void hdr_aom_free_output(void) {
  free(g_out);
  g_out = NULL;
  g_out_len = g_out_cap = 0;
}
EMSCRIPTEN_KEEPALIVE const char *hdr_aom_error(void) { return g_err; }
EMSCRIPTEN_KEEPALIVE const char *hdr_aom_version(void) {
  return aom_codec_version_str();
}
