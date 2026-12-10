// Minimal single-frame VP9 encoder shim around libvpx for an Emscripten build.
// Input: 10-bit 4:2:0 planar, 16-bit little-endian samples, limited range.
// Output: one VP9 frame (Profile 2, 10-bit), as an MP4 or WebM sample carries it.
//
// Exports (see link.sh for the EXPORTED_FUNCTIONS list):
//   int  hdr_vpx_encode(y, u, v, w, h, cpu_used, cq_level, deadline)
//        deadline: 0 = best, 1 = realtime, anything else = good quality
//                  (libvpx's VPX_DL_* values, in microseconds; 1 selects realtime mode)
//   int  hdr_vpx_set_ctrl(id, value)   queue an integer codec control for later encodes
//   void hdr_vpx_clear_ctrls(void)
//   const uint8_t *hdr_vpx_output(void), size_t hdr_vpx_output_len(void)
//   void hdr_vpx_free_output(void), const char *hdr_vpx_error(void)
//   const char *hdr_vpx_version(void)
//   malloc / free
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <emscripten/emscripten.h>

#include "vpx/vp8cx.h"
#include "vpx/vpx_encoder.h"

static uint8_t *g_out = NULL;
static size_t g_out_len = 0;
static size_t g_out_cap = 0;
static char g_err[512];

#define HDR_MAX_CTRLS 32
static int g_ctrl_id[HDR_MAX_CTRLS];
static int g_ctrl_value[HDR_MAX_CTRLS];
static int g_num_ctrls = 0;

static int fail(vpx_codec_ctx_t *ctx, int have_ctx, int code, const char *what,
                vpx_codec_err_t err) {
  const char *detail = have_ctx ? vpx_codec_error_detail(ctx) : NULL;
  snprintf(g_err, sizeof(g_err), "%s: %s%s%s", what, vpx_codec_err_to_string(err),
           detail ? " / " : "", detail ? detail : "");
  if (have_ctx) vpx_codec_destroy(ctx);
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

static int drain(vpx_codec_ctx_t *ctx, int *frames) {
  vpx_codec_iter_t iter = NULL;
  const vpx_codec_cx_pkt_t *pkt;
  while ((pkt = vpx_codec_get_cx_data(ctx, &iter)) != NULL) {
    if (pkt->kind == VPX_CODEC_CX_FRAME_PKT) {
      if (append(pkt->data.frame.buf, pkt->data.frame.sz)) return -1;
      (*frames)++;
    }
  }
  return 0;
}

// vpx_codec_control() is a macro that type-checks the control id against its
// declared argument type, so the fixed controls go through it by name...
#define CTRL(id, val)                                                    \
  do {                                                                   \
    vpx_codec_err_t e_ = vpx_codec_control(&ctx, id, val);               \
    if (e_ != VPX_CODEC_OK) return fail(&ctx, 1, -3, "control " #id, e_); \
  } while (0)

EMSCRIPTEN_KEEPALIVE
int hdr_vpx_encode(const uint16_t *y, const uint16_t *u, const uint16_t *v, int w,
                   int h, int cpu_used, int cq_level, int deadline) {
  vpx_codec_iface_t *iface = vpx_codec_vp9_cx();
  vpx_codec_enc_cfg_t cfg;
  vpx_codec_ctx_t ctx;
  vpx_codec_err_t err;

  g_out_len = 0;
  g_err[0] = 0;
  if (!y || !u || !v || w <= 0 || h <= 0) {
    snprintf(g_err, sizeof(g_err), "bad arguments");
    return -1;
  }

  err = vpx_codec_enc_config_default(iface, &cfg, 0);
  if (err != VPX_CODEC_OK) return fail(&ctx, 0, -2, "config_default", err);

  cfg.g_profile = 2; /* Profile 2: 10/12-bit 4:2:0 */
  cfg.g_bit_depth = VPX_BITS_10;
  cfg.g_input_bit_depth = 10;
  cfg.g_w = (unsigned int)w;
  cfg.g_h = (unsigned int)h;
  cfg.g_threads = 1;
  cfg.g_lag_in_frames = 0;
  cfg.g_timebase.num = 1;
  cfg.g_timebase.den = 30;
  cfg.g_pass = VPX_RC_ONE_PASS;
  cfg.g_error_resilient = 0;
  cfg.kf_mode = VPX_KF_DISABLED; /* forced below */
  cfg.kf_min_dist = 0;
  cfg.kf_max_dist = 0;
  cfg.rc_end_usage = VPX_Q; /* constant quality, driven by cq_level */
  cfg.rc_min_quantizer = 0;
  cfg.rc_max_quantizer = 63;

  err = vpx_codec_enc_init(&ctx, iface, &cfg, VPX_CODEC_USE_HIGHBITDEPTH);
  if (err != VPX_CODEC_OK) return fail(&ctx, 0, -2, "enc_init", err);

  CTRL(VP8E_SET_CPUUSED, cpu_used);
  CTRL(VP8E_SET_CQ_LEVEL, (unsigned int)cq_level);
  /* VP9's bitstream carries the matrix (BT.2020) and range, not the primaries or
   * the transfer function: those go in the container (vpcC / colr, or WebM Colour). */
  CTRL(VP9E_SET_COLOR_SPACE, VPX_CS_BT_2020);
  CTRL(VP9E_SET_COLOR_RANGE, VPX_CR_STUDIO_RANGE);
  CTRL(VP9E_SET_AQ_MODE, 0u);
  CTRL(VP9E_SET_ROW_MT, 0u);
  CTRL(VP8E_SET_ENABLEAUTOALTREF, 0u);
  for (int i = 0; i < g_num_ctrls; i++) {
    /* ...and the queued ones through the untyped entry point (all int-valued). */
    err = vpx_codec_control_(&ctx, g_ctrl_id[i], g_ctrl_value[i]);
    if (err != VPX_CODEC_OK) {
      char what[64];
      snprintf(what, sizeof(what), "control %d=%d", g_ctrl_id[i], g_ctrl_value[i]);
      return fail(&ctx, 1, -3, what, err);
    }
  }

  vpx_image_t img;
  /* Dummy non-NULL pointer: only used to fill in the descriptor; the plane
   * pointers and strides are overwritten with the caller's below. */
  if (!vpx_img_wrap(&img, VPX_IMG_FMT_I42016, (unsigned int)w, (unsigned int)h, 1,
                    (unsigned char *)y)) {
    snprintf(g_err, sizeof(g_err), "vpx_img_wrap failed");
    vpx_codec_destroy(&ctx);
    return -4;
  }
  const int cw = (w + 1) >> 1;
  img.bit_depth = 10;
  img.cs = VPX_CS_BT_2020;
  img.range = VPX_CR_STUDIO_RANGE;
  img.planes[VPX_PLANE_Y] = (unsigned char *)y;
  img.planes[VPX_PLANE_U] = (unsigned char *)u;
  img.planes[VPX_PLANE_V] = (unsigned char *)v;
  img.stride[VPX_PLANE_Y] = w * 2; /* strides are in bytes */
  img.stride[VPX_PLANE_U] = cw * 2;
  img.stride[VPX_PLANE_V] = cw * 2;

  const unsigned long dl = deadline == 0   ? VPX_DL_BEST_QUALITY
                           : deadline == 1 ? VPX_DL_REALTIME
                                           : VPX_DL_GOOD_QUALITY;
  int frames = 0;
  err = vpx_codec_encode(&ctx, &img, 0, 1, VPX_EFLAG_FORCE_KF, dl);
  if (err != VPX_CODEC_OK) return fail(&ctx, 1, -5, "encode", err);
  if (drain(&ctx, &frames)) {
    snprintf(g_err, sizeof(g_err), "out of memory collecting output");
    vpx_codec_destroy(&ctx);
    g_out_len = 0;
    return -6;
  }
  for (;;) {
    int before = frames;
    err = vpx_codec_encode(&ctx, NULL, 0, 0, 0, dl);
    if (err != VPX_CODEC_OK) return fail(&ctx, 1, -5, "flush", err);
    if (drain(&ctx, &frames)) {
      snprintf(g_err, sizeof(g_err), "out of memory collecting output");
      vpx_codec_destroy(&ctx);
      g_out_len = 0;
      return -6;
    }
    if (frames == before) break;
  }

  err = vpx_codec_destroy(&ctx);
  if (err != VPX_CODEC_OK) {
    snprintf(g_err, sizeof(g_err), "destroy: %s", vpx_codec_err_to_string(err));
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
int hdr_vpx_set_ctrl(int id, int value) {
  if (g_num_ctrls >= HDR_MAX_CTRLS) return -1;
  g_ctrl_id[g_num_ctrls] = id;
  g_ctrl_value[g_num_ctrls] = value;
  g_num_ctrls++;
  return 0;
}
EMSCRIPTEN_KEEPALIVE void hdr_vpx_clear_ctrls(void) { g_num_ctrls = 0; }

EMSCRIPTEN_KEEPALIVE const uint8_t *hdr_vpx_output(void) { return g_out; }
EMSCRIPTEN_KEEPALIVE size_t hdr_vpx_output_len(void) { return g_out_len; }
EMSCRIPTEN_KEEPALIVE void hdr_vpx_free_output(void) {
  free(g_out);
  g_out = NULL;
  g_out_len = g_out_cap = 0;
}
EMSCRIPTEN_KEEPALIVE const char *hdr_vpx_error(void) { return g_err; }
EMSCRIPTEN_KEEPALIVE const char *hdr_vpx_version(void) {
  return vpx_codec_version_str();
}
