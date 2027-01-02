#ifdef _WIN32
#include <winsock2.h>
#endif
#include <freerdp/config.h>
#include <freerdp/client.h>
#include <freerdp/addin.h>
#include <freerdp/client/channels.h>
#include <freerdp/channels/drdynvc.h>
#include <freerdp/channels/urbdrc.h>
#include <freerdp/client/disp.h>
#include <freerdp/client/rail.h>
#include <freerdp/client/rdpdr.h>
#include <freerdp/gdi/gfx.h>
#include <freerdp/window.h>
#include <freerdp/client/cliprdr.h>
#include <freerdp/utils/cliprdr_utils.h>
#include <freerdp/client/cmdline.h>
#include <freerdp/gdi/gdi.h>
#include <freerdp/input.h>
#include <freerdp/error.h>
#include <freerdp/log.h>
#include <freerdp/transport_io.h>
#include <stdio.h>
#include <freerdp/event.h>
#include <winpr/clipboard.h>
#include <winpr/synch.h>
#include <winpr/sysinfo.h>
#include <winpr/wlog.h>
#include <stdarg.h>
#include <stdint.h>
#include <string.h>

typedef struct {
    int32_t left, top, right, bottom;
} Monitor;

typedef struct {
    const char *host, *user, *domain, *password;
    const char *gateway, *gateway_user, *gateway_domain, *gateway_password;
    const char *drive;
    const char *program, *arguments, *directory;
    const char *reader, *container, *provider;
    const Monitor *monitors;
    uint32_t count, width, height, port, gateway_port, relay_port;
    const char *relay_token;
    uint8_t detect, audio, clipboard, relative, aad, dynamic;
} Options;

typedef struct {
    rdpClientContext client;
    pTCPConnect tcp_connect;
    pTransportFkt tls_connect;
    const void *output;
    CliprdrClientContext *clipboard;
    RailClientContext *rail;
    RdpdrClientContext *rdpdr;
    IWTSPlugin *usb;
    uint32_t drive_id;
    BOOL launched, active, loading_channels;
    CRITICAL_SECTION lock;
    BYTE *payload;
    UINT64 *file_sizes;
    UINT32 format, length, file_flags, file_count;
    UINT32 incoming, pending_lists;
    UINT64 paste_deadline;
    BOOL receiving, superseded, paste;
    DispClientContext *disp;
    UINT64 max_area;
    UINT32 requested_width, requested_height;
    REGION16 dirty;
    BOOL full_frame;
    UINT64 next_frame;
} Session;

extern void term_stage(const void *, const char *, int);
extern int term_verify(const void *, const BYTE *, size_t, const char *, uint16_t, int);
extern int term_clipboard_active(const void *);
extern void term_clipboard_failed(const void *);
extern void term_clipboard(const void *, int, const BYTE *, size_t);
extern void term_keyboard_indicators(const void *, int, int);
extern int term_frame(const void *, const BYTE *, uint32_t, uint32_t, uint32_t,
                      const RECTANGLE_16 *, uint32_t);
extern char *term_token(const void *, const char *, const char *);
extern void term_free_token(char *);

static int verify(freerdp *instance, const BYTE *pem, size_t len, const char *host, UINT16 port, DWORD flags) {
    Session *s = (Session *)instance->context;
    int direct = !(flags & (VERIFY_CERT_FLAG_GATEWAY | VERIFY_CERT_FLAG_REDIRECT | VERIFY_CERT_FLAG_HTTP));
    if (!pem || !host || !len || len > 4194304)
        return 0;
    term_stage(s->output, direct ? "TLS certificate" : "Gateway / TLS certificate", 0);
    return term_verify(s->output, pem, len, host, port, direct) ? 2 : 0;
}

static BOOL token(freerdp *instance, AccessTokenType kind, char **result, size_t count, ...) {
    if (kind != ACCESS_TOKEN_TYPE_AAD || count != 2)
        return FALSE;
    va_list ap;
    va_start(ap, count);
    const char *scope = va_arg(ap, const char *);
    const char *key = va_arg(ap, const char *);
    va_end(ap);
    if (!scope || !key)
        return FALSE;
    char *value = term_token(((Session *)instance->context)->output, scope, key);
    if (!value)
        return FALSE;
    *result = _strdup(value);
    term_free_token(value);
    return *result != NULL;
}

#define FILE_FORMAT 0xc001
typedef struct {
    uint64_t size;
    uint16_t name[256];
} FileInfo;

extern void term_file_state(const void *, int);
extern int term_file_read(const void *, uint32_t, uint64_t, BYTE *, uint32_t);

static UINT advertise(CliprdrClientContext *clip, UINT32 id) {
    Session *s = clip->custom;
    CLIPRDR_FORMAT format = {0};
    format.formatId = id;
    if (id == FILE_FORMAT)
        format.formatName = "FileGroupDescriptorW";
    CLIPRDR_FORMAT_LIST list = {0};
    list.common.msgType = CB_FORMAT_LIST;
    list.numFormats = id ? 1 : 0;
    list.formats = id ? &format : NULL;
    EnterCriticalSection(&s->lock);
    UINT rc = clip->ClientFormatList(clip, &list);
    if (!rc) {
        s->pending_lists++;
        s->incoming = 0;
    }
    LeaveCriticalSection(&s->lock);
    return rc;
}

static UINT capabilities(CliprdrClientContext *clip, const CLIPRDR_CAPABILITIES *caps) {
    Session *s = clip->custom;
    if (caps->cCapabilitiesSets && caps->capabilitySets->capabilitySetType == CB_CAPSTYPE_GENERAL &&
        caps->capabilitySets->capabilitySetLength >= CB_CAPSTYPE_GENERAL_LEN) {
        const CLIPRDR_GENERAL_CAPABILITY_SET *general = (const CLIPRDR_GENERAL_CAPABILITY_SET *)caps->capabilitySets;
        EnterCriticalSection(&s->lock);
        s->file_flags = general->generalFlags;
        LeaveCriticalSection(&s->lock);
    }
    return 0;
}

static void clear_payload(Session *s, int failed) {
    if (s->payload) {
        SecureZeroMemory(s->payload, s->length);
        free(s->payload);
        s->payload = NULL;
    }
    if (s->format == FILE_FORMAT) {
        free(s->file_sizes);
        s->file_sizes = NULL;
        s->file_count = 0;
        term_file_state(s->output, failed ? -1 : 0);
    } else if (failed) {
        term_clipboard_failed(s->output);
    }
    s->format = 0;
    s->length = 0;
    s->paste_deadline = 0;
    s->paste = FALSE;
}

static UINT file_contents(CliprdrClientContext *clip, const CLIPRDR_FILE_CONTENTS_REQUEST *req) {
    Session *s = clip->custom;
    CLIPRDR_FILE_CONTENTS_RESPONSE reply = {0};
    reply.common.msgType = CB_FILECONTENTS_RESPONSE;
    reply.common.msgFlags = CB_RESPONSE_FAIL;
    reply.streamId = req->streamId;
    BYTE *data = NULL;
    UINT64 offset = ((UINT64)req->nPositionHigh << 32) | req->nPositionLow;
    EnterCriticalSection(&s->lock);
    if (req->listIndex < s->file_count && (!req->haveClipDataId || req->clipDataId == 0)) {
        const UINT64 *size = &s->file_sizes[req->listIndex];
        if (req->dwFlags == FILECONTENTS_SIZE && req->cbRequested == 8) {
            reply.common.msgFlags = CB_RESPONSE_OK;
            reply.cbRequested = 8;
            reply.requestedData = (const BYTE *)size;
        } else if (req->dwFlags == FILECONTENTS_RANGE && offset <= *size &&
                   req->cbRequested <= 16 * 1024 * 1024) {
            UINT64 left = *size - offset;
            UINT32 count = left < req->cbRequested ? (UINT32)left : req->cbRequested;
            data = calloc(count ? count : 1, 1);
            if (data && term_file_read(s->output, req->listIndex, offset, data, count)) {
                reply.common.msgFlags = CB_RESPONSE_OK;
                reply.cbRequested = count;
                reply.requestedData = data;
            } else {
                clear_payload(s, 1);
            }
        }
    }
    UINT rc = clip->ClientFileContentsResponse(clip, &reply);
    free(data);
    LeaveCriticalSection(&s->lock);
    return rc;
}

static UINT ready(CliprdrClientContext *clip, const CLIPRDR_MONITOR_READY *event) {
    (void)event;
    CLIPRDR_GENERAL_CAPABILITY_SET general = {CB_CAPSTYPE_GENERAL, CB_CAPSTYPE_GENERAL_LEN,
                                              CB_CAPS_VERSION_2, CB_USE_LONG_FORMAT_NAMES |
                                              CB_STREAM_FILECLIP_ENABLED | CB_FILECLIP_NO_FILE_PATHS |
                                              CB_HUGE_FILE_SUPPORT_ENABLED};
    CLIPRDR_CAPABILITIES caps = {0};
    caps.common.msgType = CB_CLIP_CAPS;
    caps.cCapabilitiesSets = 1;
    caps.capabilitySets = (CLIPRDR_CAPABILITY_SET *)&general;
    UINT rc = clip->ClientCapabilities(clip, &caps);
    return rc ? rc : advertise(clip, 0);
}

static UINT request_clipboard(CliprdrClientContext *clip) {
    Session *s = clip->custom;
    if (!s->incoming || s->receiving)
        return 0;
    CLIPRDR_FORMAT_DATA_REQUEST request = {0};
    request.common.msgType = CB_FORMAT_DATA_REQUEST;
    request.requestedFormatId = s->incoming;
    s->receiving = TRUE;
    UINT rc = clip->ClientFormatDataRequest(clip, &request);
    if (rc)
        s->receiving = FALSE;
    return rc;
}

static UINT formats(CliprdrClientContext *clip, const CLIPRDR_FORMAT_LIST *list) {
    Session *s = clip->custom;
    CLIPRDR_FORMAT_LIST_RESPONSE ack = {0};
    ack.common.msgType = CB_FORMAT_LIST_RESPONSE;
    ack.common.msgFlags = CB_RESPONSE_OK;
    UINT rc = clip->ClientFormatListResponse(clip, &ack);
    if (rc)
        return rc;
    EnterCriticalSection(&s->lock);
    clear_payload(s, 0);
    s->superseded = s->receiving;
    s->incoming = 0;
    if (term_clipboard_active(s->output)) {
        for (UINT32 i = 0; i < list->numFormats; i++) {
            UINT32 id = list->formats[i].formatId;
            if (id == CF_UNICODETEXT) {
                s->incoming = id;
                break;
            }
            if (id == CF_DIB || (id == CF_DIBV5 && !s->incoming))
                s->incoming = id;
        }
    }
    rc = request_clipboard(clip);
    LeaveCriticalSection(&s->lock);
    return rc;
}

static UINT copied(CliprdrClientContext *clip, const CLIPRDR_FORMAT_DATA_RESPONSE *data) {
    Session *s = clip->custom;
    EnterCriticalSection(&s->lock);
    UINT32 format = s->receiving ? s->incoming : 0;
    s->receiving = FALSE;
    if (s->superseded) {
        s->superseded = FALSE;
        UINT rc = request_clipboard(clip);
        LeaveCriticalSection(&s->lock);
        return rc;
    }
    s->incoming = 0;
    LeaveCriticalSection(&s->lock);
    if (format && term_clipboard_active(s->output)) {
        if ((data->common.msgFlags & CB_RESPONSE_OK) && data->requestedFormatData)
            term_clipboard(s->output, format != CF_UNICODETEXT, data->requestedFormatData, data->common.dataLen);
        else
            term_clipboard_failed(s->output);
    }
    return 0;
}

static UINT requested(CliprdrClientContext *clip, const CLIPRDR_FORMAT_DATA_REQUEST *req) {
    Session *s = clip->custom;
    CLIPRDR_FORMAT_DATA_RESPONSE reply = {0};
    reply.common.msgType = CB_FORMAT_DATA_RESPONSE;
    reply.common.msgFlags = CB_RESPONSE_FAIL;
    EnterCriticalSection(&s->lock);
    if (req->requestedFormatId == s->format && s->payload) {
        reply.common.msgFlags = CB_RESPONSE_OK;
        reply.common.dataLen = s->length;
        reply.requestedFormatData = s->payload;
    }
    UINT rc = clip->ClientFormatDataResponse(clip, &reply);
    LeaveCriticalSection(&s->lock);
    return rc;
}

static UINT acknowledged(CliprdrClientContext *clip, const CLIPRDR_FORMAT_LIST_RESPONSE *ack) {
    Session *s = clip->custom;
    EnterCriticalSection(&s->lock);
    if (s->pending_lists && --s->pending_lists == 0 && s->payload) {
        if (ack->common.msgFlags & CB_RESPONSE_OK) {
            if (s->format == FILE_FORMAT)
                term_file_state(s->output, 1);
            s->paste = s->paste_deadline != 0;
            s->paste_deadline = 0;
        } else {
            clear_payload(s, 1);
        }
    }
    LeaveCriticalSection(&s->lock);
    return 0;
}

void term_stop_sharing(Session *s, int revoke) {
    EnterCriticalSection(&s->lock);
    if (s->format == FILE_FORMAT) {
        clear_payload(s, 0);
        if (revoke && s->clipboard)
            advertise(s->clipboard, 0);
    }
    LeaveCriticalSection(&s->lock);
}

static int publish_clipboard(Session *s, UINT32 format, BYTE *data, UINT32 length, int paste) {
    s->payload = data;
    s->length = length;
    s->format = format;
    s->paste_deadline = paste ? GetTickCount64() + 3000 : 0;
    if (advertise(s->clipboard, format) == 0)
        return 1;
    clear_payload(s, 1);
    return 0;
}

int term_upload(Session *s, const FileInfo *files, uint32_t count, int paste) {
    EnterCriticalSection(&s->lock);
    if (!s->clipboard || !(s->file_flags & CB_STREAM_FILECLIP_ENABLED)) {
        LeaveCriticalSection(&s->lock);
        return -1;
    }
    FILEDESCRIPTORW *descriptors = calloc(count, sizeof(FILEDESCRIPTORW));
    UINT64 *sizes = calloc(count, sizeof(UINT64));
    BYTE *data = NULL;
    UINT32 length = 0;
    UINT rc = ERROR_NOT_ENOUGH_MEMORY;
    if (descriptors && sizes) {
        for (uint32_t i = 0; i < count; i++) {
            FILEDESCRIPTORW *d = &descriptors[i];
            d->dwFlags = FD_ATTRIBUTES | FD_FILESIZE | FD_PROGRESSUI;
            d->dwFileAttributes = FILE_ATTRIBUTE_NORMAL;
            sizes[i] = files[i].size;
            d->nFileSizeHigh = (UINT32)(sizes[i] >> 32);
            d->nFileSizeLow = (UINT32)sizes[i];
            memcpy(d->cFileName, files[i].name, sizeof(files[i].name));
        }
        rc = cliprdr_serialize_file_list_ex(s->file_flags, descriptors, count, &data, &length);
    }
    free(descriptors);
    if (rc || !data) {
        free(sizes);
        LeaveCriticalSection(&s->lock);
        return 0;
    }
    clear_payload(s, 0);
    s->file_count = count;
    s->file_sizes = sizes;
    int ok = publish_clipboard(s, FILE_FORMAT, data, length, paste);
    LeaveCriticalSection(&s->lock);
    return ok;
}

void term_paste_file(Session *s) {
    EnterCriticalSection(&s->lock);
    if (s->format == FILE_FORMAT && !s->pending_lists)
        s->paste = TRUE;
    LeaveCriticalSection(&s->lock);
}

int term_paste(Session *s, int image, const uint8_t *data, uint32_t length) {
    BYTE *copy = malloc(length);
    if (!copy)
        return 0;
    EnterCriticalSection(&s->lock);
    if (!s->clipboard) {
        free(copy);
        LeaveCriticalSection(&s->lock);
        return 0;
    }
    memcpy(copy, data, length);
    clear_payload(s, 0);
    int ok = publish_clipboard(s, image ? CF_DIB : CF_UNICODETEXT, copy, length, 1);
    LeaveCriticalSection(&s->lock);
    return ok;
}

extern void term_window(const void *, uint32_t, int, int, int32_t, int32_t, int, uint32_t, uint32_t, int);
extern void term_order(const void *, const uint32_t *, size_t, int);
extern void term_surface(const void *, uint32_t, const BYTE *, uint32_t, uint32_t, uint32_t);
extern uint32_t term_hit(const void *, uint16_t, uint16_t);

static BOOL window_state(rdpContext *ctx, const WINDOW_ORDER_INFO *order, const WINDOW_STATE_ORDER *state) {
    UINT32 f = order->fieldFlags;
    int visible = -1;
    if (f & WINDOW_ORDER_FIELD_SHOW)
        visible = state->showState == WINDOW_SHOW || state->showState == WINDOW_SHOW_MAXIMIZED;
    term_window(((Session *)ctx)->output, order->windowId, !!(f & WINDOW_ORDER_STATE_NEW),
                !!(f & WINDOW_ORDER_FIELD_WND_OFFSET), state->windowOffsetX, state->windowOffsetY,
                !!(f & WINDOW_ORDER_FIELD_WND_SIZE), state->windowWidth, state->windowHeight, visible);
    return TRUE;
}

static BOOL window_delete(rdpContext *ctx, const WINDOW_ORDER_INFO *order) {
    term_window(((Session *)ctx)->output, order->windowId, -1, 0, 0, 0, 0, 0, 0, 0);
    return TRUE;
}

static BOOL desktop_order(rdpContext *ctx, const WINDOW_ORDER_INFO *order, const MONITORED_DESKTOP_ORDER *desktop) {
    Session *s = (Session *)ctx;
    UINT32 f = order->fieldFlags;
    if (f & WINDOW_ORDER_FIELD_DESKTOP_ARC_BEGAN)
        term_order(s->output, NULL, 0, TRUE);
    if (f & WINDOW_ORDER_FIELD_DESKTOP_ZORDER)
        term_order(s->output, desktop->windowIds, desktop->numWindowIds, FALSE);
    if ((f & WINDOW_ORDER_FIELD_DESKTOP_ARC_COMPLETED) && !s->launched) {
        if (!s->rail || client_rail_server_start_cmd(s->rail) != 0)
            return FALSE;
        s->launched = TRUE;
    }
    return TRUE;
}

static UINT exec_result(RailClientContext *rail, const RAIL_EXEC_RESULT_ORDER *result) {
    (void)rail;
    return result->execResult == RAIL_EXEC_S_OK ? 0 : ERROR_INTERNAL_ERROR;
}

static UINT window_surface(RdpgfxClientContext *gfx, gdiGfxSurface *surface) {
    rdpGdi *gdi = gfx->custom;
    if (!surface->data || surface->windowId > UINT32_MAX || surface->mappedWidth > surface->width ||
        surface->mappedHeight > surface->height || surface->scanline < (uint64_t)surface->mappedWidth * 4 ||
        (uint64_t)surface->mappedWidth * surface->mappedHeight > 16777216)
        return ERROR_INVALID_DATA;
    if (surface->mappedWidth && surface->mappedHeight)
        term_surface(((Session *)gdi->context)->output, (UINT32)surface->windowId, surface->data,
                     surface->mappedWidth, surface->mappedHeight, surface->scanline);
    region16_clear(&surface->invalidRegion);
    return 0;
}

static void send_layout(Session *s) {
    UINT32 w = s->requested_width, h = s->requested_height;
    if (!s->disp || !w || !h || (UINT64)w * h > s->max_area)
        return;
    DISPLAY_CONTROL_MONITOR_LAYOUT layout = {0};
    layout.Flags = DISPLAY_CONTROL_MONITOR_PRIMARY;
    layout.Width = w;
    layout.Height = h;
    layout.PhysicalWidth = (w * 254 + 480) / 960;
    layout.PhysicalHeight = (h * 254 + 480) / 960;
    layout.DesktopScaleFactor = 100;
    layout.DeviceScaleFactor = 100;
    if (s->disp->SendMonitorLayout(s->disp, 1, &layout) == CHANNEL_RC_OK) {
        s->requested_width = 0;
        s->requested_height = 0;
    }
}

static UINT display_caps(DispClientContext *disp, UINT32 monitors, UINT32 a, UINT32 b) {
    Session *s = disp->custom;
    EnterCriticalSection(&s->lock);
    if (s->disp == disp) {
        UINT64 area = (UINT64)a * b;
        s->max_area = (area > 16777216 ? 16777216 : area) * monitors;
        send_layout(s);
    }
    LeaveCriticalSection(&s->lock);
    return CHANNEL_RC_OK;
}

void term_resize(Session *s, uint32_t w, uint32_t h) {
    if (w < 320 || w > 8192 || w % 2 || h < 200 || h > 4096 || (UINT64)w * h > 16777216)
        return;
    EnterCriticalSection(&s->lock);
    s->requested_width = w;
    s->requested_height = h;
    send_layout(s);
    LeaveCriticalSection(&s->lock);
}

static void connected(void *context, const ChannelConnectedEventArgs *e) {
    Session *s = context;
    if (strcmp(e->name, CLIPRDR_SVC_CHANNEL_NAME) == 0) {
        CliprdrClientContext *clip = e->pInterface;
        clip->custom = s;
        clip->MonitorReady = ready;
        clip->ServerCapabilities = capabilities;
        clip->ServerFileContentsRequest = file_contents;
        clip->ServerFormatList = formats;
        clip->ServerFormatListResponse = acknowledged;
        clip->ServerFormatDataRequest = requested;
        clip->ServerFormatDataResponse = copied;
        s->clipboard = clip;
    } else {
        freerdp_client_OnChannelConnectedEventHandler(context, e);
        if (strcmp(e->name, RDPDR_SVC_CHANNEL_NAME) == 0) {
            s->rdpdr = e->pInterface;
        } else if (strcmp(e->name, DISP_DVC_CHANNEL_NAME) == 0) {
            EnterCriticalSection(&s->lock);
            s->disp = e->pInterface;
            s->disp->custom = s;
            s->disp->DisplayControlCaps = display_caps;
            LeaveCriticalSection(&s->lock);
        } else if (strcmp(e->name, RAIL_SVC_CHANNEL_NAME) == 0) {
            s->rail = e->pInterface;
            s->rail->ServerExecuteResult = exec_result;
        } else if (strcmp(e->name, RDPGFX_DVC_CHANNEL_NAME) == 0) {
            RdpgfxClientContext *gfx = e->pInterface;
            gfx->UpdateWindowFromSurface = window_surface;
        }
    }
}

static void disconnected(void *context, const ChannelDisconnectedEventArgs *e) {
    Session *s = context;
    if (strcmp(e->name, CLIPRDR_SVC_CHANNEL_NAME) == 0) {
        EnterCriticalSection(&s->lock);
        s->clipboard = NULL;
        s->file_flags = 0;
        s->incoming = s->pending_lists = 0;
        s->receiving = s->superseded = FALSE;
        clear_payload(s, 0);
        LeaveCriticalSection(&s->lock);
    } else {
        if (strcmp(e->name, RDPDR_SVC_CHANNEL_NAME) == 0) {
            s->rdpdr = NULL;
            s->drive_id = 0;
        } else if (strcmp(e->name, DRDYNVC_SVC_CHANNEL_NAME) == 0) {
            s->usb = NULL;
        } else if (strcmp(e->name, DISP_DVC_CHANNEL_NAME) == 0) {
            EnterCriticalSection(&s->lock);
            s->disp = NULL;
            s->max_area = 0;
            LeaveCriticalSection(&s->lock);
        } else if (strcmp(e->name, RAIL_SVC_CHANNEL_NAME) == 0)
            s->rail = NULL;
        freerdp_client_OnChannelDisconnectedEventHandler(context, e);
    }
}

static BOOL end_paint(rdpContext *ctx) {
    Session *s = (Session *)ctx;
    rdpGdi *gdi = ctx->gdi;
    HGDI_WND wnd = gdi->primary->hdc->hwnd;
    if (wnd->invalid->null)
        return TRUE;
    if (s->full_frame || freerdp_settings_get_bool(ctx->settings, FreeRDP_RemoteApplicationMode)) {
        if (!region16_is_empty(&s->dirty))
            return TRUE;
        RECTANGLE_16 screen = {0, 0, (UINT16)gdi->width, (UINT16)gdi->height};
        return region16_union_rect(&s->dirty, &s->dirty, &screen);
    }
    BOOL aggregate = wnd->ninvalid <= 0 || wnd->ninvalid > 32;
    INT32 count = aggregate ? 1 : wnd->ninvalid;
    for (INT32 i = 0; i < count; i++) {
        const GDI_RGN *r = aggregate ? wnd->invalid : &wnd->cinvalid[i];
        INT64 right = (INT64)r->x + r->w, bottom = (INT64)r->y + r->h;
        if (r->x >= gdi->width || r->y >= gdi->height || right <= 0 || bottom <= 0)
            continue;
        RECTANGLE_16 rect = {
            (UINT16)(r->x < 0 ? 0 : r->x), (UINT16)(r->y < 0 ? 0 : r->y),
            (UINT16)(right > gdi->width ? gdi->width : right),
            (UINT16)(bottom > gdi->height ? gdi->height : bottom)
        };
        if (!region16_union_rect(&s->dirty, &s->dirty, &rect))
            return FALSE;
        if (region16_n_rects(&s->dirty) > 32) {
            RECTANGLE_16 bounds = *region16_extents(&s->dirty);
            region16_clear(&s->dirty);
            if (!region16_union_rect(&s->dirty, &s->dirty, &bounds))
                return FALSE;
        }
    }
    return TRUE;
}

static BOOL publish_frame(Session *s) {
    if (region16_is_empty(&s->dirty))
        return TRUE;
    rdpGdi *gdi = s->client.context.gdi;
    if (!gdi || !gdi->primary_buffer || gdi->width < 1 || gdi->height < 1 ||
        (UINT64)gdi->width * gdi->height > 16777216 || gdi->stride < (UINT32)gdi->width * 4)
        return FALSE;
    UINT32 count = 0;
    const RECTANGLE_16 *rects = region16_rects(&s->dirty, &count);
    UINT64 now = GetTickCount64();
    if (term_frame(s->output, gdi->primary_buffer, gdi->width, gdi->height, gdi->stride, rects, count)) {
        s->full_frame = FALSE;
        region16_clear(&s->dirty);
        s->next_frame = now + 16;
    }
    return TRUE;
}

static BOOL valid_size(rdpSettings *settings) {
    UINT32 w = freerdp_settings_get_uint32(settings, FreeRDP_DesktopWidth);
    UINT32 h = freerdp_settings_get_uint32(settings, FreeRDP_DesktopHeight);
    return w && h && w <= UINT16_MAX && h <= UINT16_MAX && (uint64_t)w * h <= 16777216;
}

static BOOL keyboard_indicators(rdpContext *ctx, UINT16 flags) {
    Session *s = (Session *)ctx;
    term_keyboard_indicators(s->output, flags & KBD_SYNC_CAPS_LOCK, flags & KBD_SYNC_NUM_LOCK);
    return TRUE;
}

static BOOL resize(rdpContext *ctx) {
    Session *s = (Session *)ctx;
    if (!valid_size(ctx->settings) ||
        !gdi_resize(ctx->gdi, freerdp_settings_get_uint32(ctx->settings, FreeRDP_DesktopWidth),
                    freerdp_settings_get_uint32(ctx->settings, FreeRDP_DesktopHeight)))
        return FALSE;
    region16_clear(&s->dirty);
    s->full_frame = TRUE;
    return TRUE;
}

static WINPR_TLS int socket_error;

static BOOL socket_message(const wLogMessage *msg) {
    if (msg->FunctionName && strcmp(msg->FunctionName, "freerdp_tcp_connect_timeout") == 0 &&
        msg->TextString && strstr(msg->TextString, " failed with error: ")) {
        const char *number = strrchr(msg->TextString, '[');
        int error = 0;
        if (number && sscanf(number, "[%d]", &error) == 1 && error > 0)
            socket_error = error;
    }
    return TRUE;
}

static int trace_tcp(rdpContext *ctx, rdpSettings *settings, const char *host, int port, DWORD timeout) {
    Session *s = (Session *)ctx;
    term_stage(s->output, "TCP", 0);
    socket_error = 0;
    UINT64 start = GetTickCount64();
    int socket = s->tcp_connect(ctx, settings, host, port, timeout);
    if (socket >= 0)
        term_stage(s->output, "TCP OK", 0);
    else if (freerdp_get_last_error(ctx) == FREERDP_ERROR_DNS_NAME_NOT_FOUND ||
             freerdp_get_last_error(ctx) == FREERDP_ERROR_DNS_ERROR)
        term_stage(s->output, "DNS", 0);
    else if (!socket_error && timeout && GetTickCount64() - start >= timeout)
        term_stage(s->output, "TCP timeout", 0);
    else
        term_stage(s->output, "TCP failed", socket_error);
    return socket;
}

static BOOL trace_tls(rdpTransport *transport) {
    Session *s = (Session *)transport_get_context(transport);
    term_stage(s->output, "TLS", 0);
    BOOL ok = s->tls_connect(transport);
    term_stage(s->output, ok ? "TLS OK" : "TLS failed", 0);
    return ok;
}

static void state_changed(void *context, const StateChangedEventArgs *event) {
    if (event->newState != CONNECTION_STATE_INITIAL)
        term_stage(((Session *)context)->output, freerdp_state_string(event->newState), 0);
}

static INIT_ONCE addin_once = INIT_ONCE_STATIC_INIT;
static CRITICAL_SECTION addin_lock;

static BOOL CALLBACK init_addins(PINIT_ONCE once, PVOID param, PVOID *context) {
    (void)once;
    (void)param;
    (void)context;
    wLog *root = WLog_GetRoot();
    WLog_SetLogLevel(root, WLOG_OFF);
    wLogCallbacks callbacks = {0};
    callbacks.message = socket_message;
    if (WLog_SetLogAppenderType(root, WLOG_APPENDER_CALLBACK) &&
        WLog_ConfigureAppender(WLog_GetLogAppender(root), "callbacks", &callbacks) &&
        WLog_OpenAppender(root))
        WLog_SetLogLevel(WLog_Get(FREERDP_TAG("core")), WLOG_WARN);
    InitializeCriticalSection(&addin_lock);
    return TRUE;
}

static BOOL load_channels(freerdp *instance) {
    EnterCriticalSection(&addin_lock);
    BOOL loaded = freerdp_client_load_channels(instance);
    LeaveCriticalSection(&addin_lock);
    return loaded;
}

static BOOL pre_connect(freerdp *instance) {
    wPubSub *events = instance->context->pubSub;
    return PubSub_SubscribeStateChanged(events, state_changed) >= 0 &&
           PubSub_SubscribeChannelConnected(events, connected) >= 0 &&
           PubSub_SubscribeChannelDisconnected(events, disconnected) >= 0;
}

static BOOL post_connect(freerdp *instance) {
    rdpContext *ctx = instance->context;
    if (!valid_size(ctx->settings) || !gdi_init(instance, PIXEL_FORMAT_BGRX32))
        return FALSE;
    ((Session *)ctx)->full_frame = TRUE;
    ctx->update->EndPaint = end_paint;
    ctx->update->DesktopResize = resize;
    ctx->update->SetKeyboardIndicators = keyboard_indicators;
    if (freerdp_settings_get_bool(ctx->settings, FreeRDP_RemoteApplicationMode)) {
        ctx->update->window->WindowCreate = window_state;
        ctx->update->window->WindowUpdate = window_state;
        ctx->update->window->WindowDelete = window_delete;
        ctx->update->window->MonitoredDesktop = desktop_order;
    }
    Session *s = (Session *)ctx;
    EnterCriticalSection(&addin_lock);
    s->loading_channels = TRUE;
    return TRUE;
}

static void post_disconnect(freerdp *instance) {
    rdpContext *ctx = instance->context;
    PubSub_UnsubscribeStateChanged(ctx->pubSub, state_changed);
    PubSub_UnsubscribeChannelConnected(ctx->pubSub, connected);
    PubSub_UnsubscribeChannelDisconnected(ctx->pubSub, disconnected);
    gdi_free(instance);
}

static BOOL reject_redirect(freerdp *instance) {
    (void)instance;
    return FALSE;
}

static BOOL initialize(freerdp *instance, rdpContext *context) {
    (void)context;
    instance->LoadChannels = load_channels;
    instance->PreConnect = pre_connect;
    instance->PostConnect = post_connect;
    instance->PostDisconnect = post_disconnect;
    instance->Redirect = reject_redirect;
    instance->AuthenticateEx = NULL;
    instance->ChooseSmartcard = NULL;
    instance->RetryDialog = NULL;
    instance->PresentGatewayMessage = NULL;
    instance->VerifyX509Certificate = verify;
    instance->GetAccessToken = token;
    return TRUE;
}

#define SET(type, key, value) do { if (!freerdp_settings_set_##type(cfg, FreeRDP_##key, value)) return FALSE; } while (0)

static UINT VCAPITYPE usb_entry(IDRDYNVC_ENTRY_POINTS *ep) {
    PVIRTUALCHANNELENTRY entry = freerdp_channels_load_static_addin_entry(
        URBDRC_CHANNEL_NAME, NULL, NULL, FREERDP_ADDIN_CHANNEL_DYNAMIC);
    if (!entry)
        return CHANNEL_RC_OK;
    PDVC_PLUGIN_ENTRY load = WINPR_FUNC_PTR_CAST(entry, PDVC_PLUGIN_ENTRY);
    UINT rc = load(ep);
    IWTSPlugin *plugin = ep->GetPlugin(ep, URBDRC_CHANNEL_NAME);
    if (rc != CHANNEL_RC_OK) {
        if (plugin)
            plugin->Initialize = NULL;
        return CHANNEL_RC_OK;
    }
    Session *s = (Session *)ep->GetRdpContext(ep);
    s->usb = plugin;
    return CHANNEL_RC_OK;
}

static PVIRTUALCHANNELENTRY load_addin(LPCSTR name, LPCSTR subsystem, LPCSTR type, DWORD flags) {
    if (flags == FREERDP_ADDIN_CHANNEL_DYNAMIC && strcmp(name, URBDRC_CHANNEL_NAME) == 0)
        return WINPR_FUNC_PTR_CAST(&usb_entry, PVIRTUALCHANNELENTRY);
    return freerdp_channels_load_static_addin_entry(name, subsystem, type, flags);
}

IWTSPlugin *term_usb_plugin(void *session) {
    return ((Session *)session)->usb;
}

static BOOL configure(rdpSettings *cfg, const Options *o) {
    SET(string, ServerHostname, o->host);
    SET(uint32, ServerPort, o->port);
    if (o->relay_port) {
        SET(uint32, ProxyType, PROXY_TYPE_HTTP);
        SET(string, ProxyHostname, "127.0.0.1");
        SET(uint16, ProxyPort, (UINT16)o->relay_port);
        SET(string, ProxyUsername, "termian");
        SET(string, ProxyPassword, o->relay_token);
    }
    SET(string, ClientHostname, "Termian");
    SET(uint32, DesktopWidth, o->width);
    SET(uint32, DesktopHeight, o->height);
    SET(uint32, ColorDepth, 32);
    SET(uint32, TcpConnectTimeout, 15000);
    SET(bool, ExternalCertificateManagement, TRUE);
    SET(bool, RdpSecurity, FALSE);
    SET(bool, TlsSecurity, FALSE);
    SET(bool, ExtSecurity, FALSE);
    SET(bool, RdstlsSecurity, FALSE);
    SET(bool, NlaSecurity, !o->aad);
    SET(bool, AadSecurity, o->aad);
    SET(bool, AutoReconnectionEnabled, FALSE);
    SET(bool, SoftwareGdi, TRUE);
    SET(bool, SupportGraphicsPipeline, TRUE);
    SET(bool, FastPathOutput, TRUE);
    SET(bool, FrameMarkerCommandEnabled, TRUE);
#ifdef WITH_GFX_H264
    SET(bool, GfxH264, TRUE);
    SET(bool, GfxAVC444, TRUE);
    SET(bool, GfxAVC444v2, TRUE);
#endif
    SET(bool, SupportDisplayControl, o->dynamic);
    SET(bool, DynamicResolutionUpdate, o->dynamic);
    SET(bool, DeviceRedirection, TRUE);
    SET(bool, RedirectClipboard, TRUE);
    SET(uint32, ClipboardFeatureMask, CLIPRDR_FLAG_LOCAL_TO_REMOTE_FILES |
        (o->clipboard ? CLIPRDR_FLAG_LOCAL_TO_REMOTE | CLIPRDR_FLAG_REMOTE_TO_LOCAL : 0));
    SET(bool, AudioPlayback, o->audio == 1);
    SET(bool, RemoteConsoleAudio, o->audio == 2);
    SET(bool, AudioCapture, FALSE);
    SET(bool, MultiTouchInput, TRUE);
    SET(bool, MouseUseRelativeMove, o->relative);
    if (!o->aad) {
        SET(string, Username, o->user);
        if (o->domain[0])
            SET(string, Domain, o->domain);
        SET(string, Password, o->password);
    }
    if (o->reader[0]) {
        SET(bool, SmartcardLogon, TRUE);
        SET(bool, RedirectSmartCards, TRUE);
        SET(bool, PasswordIsSmartcardPin, TRUE);
        SET(string, ReaderName, o->reader);
        SET(string, ContainerName, o->container);
        SET(string, CspName, o->provider);
    }
    if (o->gateway[0]) {
        SET(bool, GatewayEnabled, TRUE);
        SET(bool, GatewayBypassLocal, o->detect);
        SET(string, GatewayHostname, o->gateway);
        SET(uint32, GatewayPort, o->gateway_port);
        SET(bool, GatewayUseSameCredentials, FALSE);
        SET(string, GatewayUsername, o->gateway_user);
        SET(string, GatewayDomain, o->gateway_domain);
        SET(string, GatewayPassword, o->gateway_password);
    }
    if (o->count > 1) {
        rdpMonitor monitors[16] = {0};
        if (o->count > 16)
            return FALSE;
        for (uint32_t i = 0; i < o->count; i++) {
            const Monitor *m = &o->monitors[i];
            monitors[i].x = m->left;
            monitors[i].y = m->top;
            monitors[i].width = m->right - m->left + 1;
            monitors[i].height = m->bottom - m->top + 1;
            monitors[i].orig_screen = i;
            monitors[i].is_primary = i == 0;
        }
        SET(bool, UseMultimon, TRUE);
        if (!freerdp_settings_set_monitor_def_array_sorted(cfg, monitors, o->count))
            return FALSE;
    }
    const char *args[] = {"Shared", o->drive};
    RDPDR_DEVICE *drive = freerdp_device_new(RDPDR_DTYP_FILESYSTEM, o->drive[0] ? 2 : 1, args);
    if (!drive || !freerdp_device_collection_add(cfg, drive)) {
        freerdp_device_free(drive);
        return FALSE;
    }
    const char *usb[] = {URBDRC_CHANNEL_NAME};
    if (!freerdp_client_add_dynamic_channel(cfg, 1, usb))
        return FALSE;
    if (o->program[0]) {
        SET(bool, RemoteApplicationMode, TRUE);
        SET(string, RemoteApplicationProgram, o->program);
        SET(string, RemoteApplicationCmdLine, o->arguments);
        SET(string, RemoteApplicationWorkingDir, o->directory);
        SET(string, ShellWorkingDirectory, o->directory);
        SET(bool, Workarea, TRUE);
        SET(bool, DisableWallpaper, TRUE);
        SET(bool, DisableFullWindowDrag, TRUE);
    }
    return TRUE;
}

Session *term_new(const void *output) {
    RDP_CLIENT_ENTRY_POINTS ep = {0};
    ep.Version = RDP_CLIENT_INTERFACE_VERSION;
    ep.Size = sizeof(ep);
    ep.ContextSize = sizeof(Session);
    ep.ClientNew = initialize;
    if (!InitOnceExecuteOnce(&addin_once, init_addins, NULL, NULL))
        return NULL;
#ifdef _WIN32
    WSADATA data;
    if (WSAStartup(MAKEWORD(2, 2), &data) != 0)
        return NULL;
#endif
    EnterCriticalSection(&addin_lock);
    Session *s = (Session *)freerdp_client_context_new(&ep);
    if (s && freerdp_register_addin_provider(load_addin, 0) != CHANNEL_RC_OK) {
        freerdp_client_context_free(&s->client.context);
        s = NULL;
    }
    LeaveCriticalSection(&addin_lock);
    if (s) {
        InitializeCriticalSection(&s->lock);
        region16_init(&s->dirty);
        s->output = output;
    }
#ifdef _WIN32
    else
        WSACleanup();
#endif
    return s;
}

int term_connect(Session *s, const Options *o) {
    rdpContext *ctx = &s->client.context;
    if (!configure(ctx->settings, o))
        return -1;
    const rdpTransportIo *defaults = freerdp_get_io_callbacks(ctx);
    if (!defaults || !defaults->TCPConnect || !defaults->TLSConnect)
        return -1;
    rdpTransportIo io = *defaults;
    s->tcp_connect = io.TCPConnect;
    s->tls_connect = io.TLSConnect;
    io.TCPConnect = trace_tcp;
    io.TLSConnect = trace_tls;
    if (!freerdp_set_io_callbacks(ctx, &io))
        return -1;
    s->active = freerdp_connect(ctx->instance);
    if (s->loading_channels) {
        s->loading_channels = FALSE;
        LeaveCriticalSection(&addin_lock);
    }
    return s->active ? 1 : 0;
}

int term_logon_failed(Session *s) {
    return freerdp_get_last_error(&s->client.context) == FREERDP_ERROR_CONNECT_LOGON_FAILURE;
}

const char *term_error(Session *s, uint32_t *code, const char **name) {
    *code = freerdp_get_last_error(&s->client.context);
    *name = *code ? freerdp_get_last_error_name(*code) : NULL;
    return *code ? freerdp_get_last_error_string(*code) : NULL;
}

void term_close(Session *s) {
    rdpContext *ctx = &s->client.context;
    if (s->active)
        freerdp_disconnect(ctx->instance);
    clear_payload(s, 0);
    region16_uninit(&s->dirty);
    DeleteCriticalSection(&s->lock);
    freerdp_client_context_free(ctx);
#ifdef _WIN32
    WSACleanup();
#endif
}

int term_share_folder(Session *s, const char *path) {
    RdpdrClientContext *channel = s->rdpdr;
    if (!channel || !channel->RdpdrRegisterDevice || !channel->RdpdrUnregisterDevice)
        return 0;

    if (path && (!path[0] || strlen(path) >= MAX_PATH))
        return 0;
    rdpSettings *cfg = s->client.context.settings;
    RDPDR_DRIVE *initial = (RDPDR_DRIVE *)freerdp_device_collection_find(cfg, "Shared");
    if (initial && initial->Path) {
        if (!initial->device.Id)
            return 0;
        s->drive_id = initial->device.Id;
        free(initial->Path);
        initial->Path = NULL;
        initial->device.Id = 0;
    }
    if (s->drive_id) {
        UINT rc = channel->RdpdrUnregisterDevice(channel, 1, &s->drive_id);
        s->drive_id = 0;
        if (rc != CHANNEL_RC_OK)
            return -1;
    }
    if (!path)
        return 1;

    const char *args[] = {"Shared", path};
    RDPDR_DEVICE *drive = freerdp_device_new(RDPDR_DTYP_FILESYSTEM, 2, args);
    if (!drive)
        return -1;
    UINT rc = channel->RdpdrRegisterDevice(channel, drive, &s->drive_id);
    freerdp_device_free(drive);
    if (rc != CHANNEL_RC_OK || !s->drive_id) {
        if (s->drive_id) {
            UINT removed = channel->RdpdrUnregisterDevice(channel, 1, &s->drive_id);
            (void)removed;
            s->drive_id = 0;
        }
        return -1;
    }
    return 1;
}

int term_key(Session *s, uint16_t code, int down, int unicode) {
    rdpInput *input = s->client.context.input;
    UINT16 flags = down ? 0 : KBD_FLAGS_RELEASE;
    if (!unicode && code == 0x146)
        return !down || freerdp_input_send_keyboard_pause_event(input);
    if (unicode)
        return freerdp_input_send_unicode_keyboard_event(input, flags, code);
    return freerdp_input_send_keyboard_event(input, flags | (code & KBD_FLAGS_EXTENDED), (UINT8)code);
}

int term_pointer(Session *s, uint16_t x, uint16_t y, uint8_t button, int down, int16_t wheel) {
    rdpContext *ctx = &s->client.context;
    if (button && down && s->rail) {
        UINT32 id = term_hit(s->output, x, y);
        RAIL_ACTIVATE_ORDER activate = {id, TRUE};
        if (id && s->rail->ClientActivate(s->rail, &activate) != 0)
            return 0;
    }
    UINT16 flags = PTR_FLAGS_MOVE;
    if (wheel)
        flags = PTR_FLAGS_WHEEL | (wheel & WheelRotationMask);
    else if (button)
        flags = (button == 1 ? PTR_FLAGS_BUTTON1 : button == 4 ? PTR_FLAGS_BUTTON2 : PTR_FLAGS_BUTTON3)
                | (down ? PTR_FLAGS_DOWN : 0);
    else if (freerdp_settings_get_bool(ctx->settings, FreeRDP_MouseUseRelativeMove) &&
             freerdp_settings_get_bool(ctx->settings, FreeRDP_HasRelativeMouseEvent))
        return 1;
    return freerdp_input_send_mouse_event(ctx->input, flags, x, y);
}

int term_relative(Session *s, int16_t x, int16_t y) {
    rdpContext *ctx = &s->client.context;
    if (!freerdp_settings_get_bool(ctx->settings, FreeRDP_HasRelativeMouseEvent))
        return 1;
    return freerdp_input_send_rel_mouse_event(ctx->input, PTR_FLAGS_MOVE, x, y);
}

int term_touch(Session *s, int32_t id, uint32_t phase, uint16_t x, uint16_t y) {
    return !s->client.rdpei || freerdp_client_handle_touch(&s->client, phase, id, 0, x, y);
}

int term_step(Session *s) {
    rdpContext *ctx = &s->client.context;
    HANDLE handles[MAXIMUM_WAIT_OBJECTS];
    if (freerdp_shall_disconnect_context(ctx))
        return 0;
    DWORD count = freerdp_get_event_handles(ctx, handles, MAXIMUM_WAIT_OBJECTS);
    UINT64 now = GetTickCount64();
    DWORD wait = s->next_frame > now && s->next_frame - now < 10 ? (DWORD)(s->next_frame - now) : 10;
    if (!count || WaitForMultipleObjects(count, handles, FALSE, wait) == WAIT_FAILED)
        return -1;
    if (!freerdp_check_event_handles(ctx))
        return freerdp_shall_disconnect_context(ctx) ? 0 : -1;
    if (GetTickCount64() >= s->next_frame) {
        rdp_update_lock(ctx->update);
        BOOL ok = publish_frame(s);
        rdp_update_unlock(ctx->update);
        if (!ok)
            return -1;
    }
    EnterCriticalSection(&s->lock);
    if (s->paste_deadline && GetTickCount64() >= s->paste_deadline)
        clear_payload(s, 1);
    BOOL waiting = s->paste_deadline != 0;
    BOOL paste = s->paste;
    s->paste = FALSE;
    LeaveCriticalSection(&s->lock);
    if (waiting)
        return 2;
    if (paste && !(term_key(s, 29, 1, 0) && term_key(s, 47, 1, 0) &&
                   term_key(s, 47, 0, 0) && term_key(s, 29, 0, 0)))
        return -1;
    return 1;
}
