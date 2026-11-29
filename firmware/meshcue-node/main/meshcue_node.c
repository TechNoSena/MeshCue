/*
 * MeshCue node firmware — one image for all four ESP32-WROVER-IE boards.
 *
 * Each node, in turn, broadcasts a burst of ESP-NOW probes. The other three
 * capture CSI from those probes. After the last node's burst, every node sends
 * one small UDP report to the Pi with, per transmitter, the mean CSI amplitude
 * and its variance over that burst.
 *
 * The node id comes from the board's own MAC, so there is nothing to configure
 * per board: flash the same binary to all four.
 *
 * Cycle, with the defaults below (6 probes, 8 ms apart):
 *   N0 burst (~55 ms) -> N1 -> N2 -> N3 -> everyone reports -> idle until
 *   CYCLE_PERIOD_MS (600) after the cycle began -> N0 starts again.
 *   Measured: about 1.4 cycles a second.
 */

#include <string.h>
#include <math.h>
#include <errno.h>
#include <inttypes.h>
#include <stdbool.h>

#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/queue.h"
#include "freertos/event_groups.h"
#include "freertos/semphr.h"

#include "esp_log.h"
#include "esp_mac.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "esp_wifi.h"
#include "esp_now.h"
#include "esp_timer.h"
#include "esp_system.h"
#include "nvs_flash.h"

#include "lwip/sockets.h"
#include "lwip/inet.h"

static const char *TAG = "meshcue";

/* ---------------- configuration ---------------- */

#define NODE_COUNT        4
#define PROBES_PER_SLOT   CONFIG_MESHCUE_PROBES_PER_SLOT
#define PROBE_GAP_MS      CONFIG_MESHCUE_PROBE_GAP_MS
#define SLOT_GAP_MS       4      /* pause before taking over the next slot    */
#define CYCLE_GUARD_MS    12     /* pause after the report slot, before N0    */
#define PREV_QUIET_MS     25     /* predecessor heard, then quiet -> my turn  */
#define CYCLE_PERIOD_MS   CONFIG_MESHCUE_CYCLE_PERIOD_MS
#define POLL_MS           5      /* event loop tick                           */
#define CYCLE_TIMEOUT_MS  900    /* total silence -> recover (NOT pacing)     */

/* The four boards, in node order. Taken from docs/NODES.md. */
static const uint8_t NODE_MACS[NODE_COUNT][6] = {
    {0xe0, 0x8c, 0xfe, 0xb9, 0x57, 0x6c},   /* N0 */
    {0x28, 0x05, 0xa5, 0x45, 0x08, 0x30},   /* N1 */
    {0xe0, 0x8c, 0xfe, 0xb9, 0x5e, 0x5c},   /* N2 */
    {0x28, 0x05, 0xa5, 0x45, 0x16, 0x04},   /* N3 */
};

static const uint8_t BROADCAST[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};

/* ---------------- wire formats ---------------- */

/* probe, sent over ESP-NOW */
#define PROBE_MAGIC "MCUP"
#define PROBE_LEN   12
/*  0..3 magic | 4 ver | 5 tx_node | 6..9 cycle | 10 seq | 11 last  */

/* report, sent over UDP to the Pi */
#define REPORT_MAGIC "MCU1"
#define REPORT_HDR   11
#define REPORT_REC   12
/* hdr:  0..3 magic | 4 ver | 5 rx_node | 6..9 cycle | 10 n_rec
   rec:  0 tx | 1 pkts | 2 rssi | 3 flags | 4..7 amp (f32) | 8..11 var (f32) */

/* ---------------- state ---------------- */

typedef struct {
    uint32_t n;
    double   sum;      /* sum of per-probe mean amplitude    */
    double   sum2;     /* sum of squares, for the variance   */
    int32_t  rssi_sum;
} acc_t;

typedef struct {
    uint8_t  tx;
    uint8_t  last;
    uint32_t cycle;
} probe_evt_t;

static int             s_node_id = -1;
static uint8_t         s_active = 0x0f;  /* bit per node in use, from Kconfig */
static uint32_t        s_cycle;
static bool            s_reported;      /* has this cycle's report gone out? */
static uint32_t        s_quiet;         /* consecutive timeouts with nothing heard */

/*
 * Radio diagnostics. "Nothing works" has too many candidate causes to guess
 * between — these separate them: frames not sent, sent but not received,
 * received but rejected by the MAC table, or received fine with no CSI.
 */
static volatile uint32_t s_now_rx, s_now_ok, s_tx_fail;
/* CSI, counted at every exit so none of it hides: s_csi_cb is incremented
   before any check at all, so cb - (bad + foreign + zero + used) is zero by
   construction and "the driver never called us" cannot be confused with "it
   called us and we threw it away". */
static volatile uint32_t s_csi_cb, s_csi_bad, s_csi_foreign, s_csi_zero, s_csi_ok;
static uint8_t           s_stray[6];
static volatile bool     s_stray_seen;
static acc_t           s_acc[NODE_COUNT];
static portMUX_TYPE    s_mux = portMUX_INITIALIZER_UNLOCKED;
static QueueHandle_t   s_evq;
static SemaphoreHandle_t s_tx_done;   /* one probe on the air at a time */
static int             s_sock = -1;
static struct sockaddr_in s_pi;
static EventGroupHandle_t s_wifi_events;
#define WIFI_GOT_IP BIT0

/* ---------------- helpers ---------------- */

static bool node_active(int id) { return id >= 0 && id < NODE_COUNT && ((s_active >> id) & 1); }

/* "0,1,3" -> 0b1011. Anything that is not a valid id is ignored. N0 opens
   every cycle, so it is forced in. */
static void parse_active(void)
{
    s_active = 0;
    for (const char *p = CONFIG_MESHCUE_ACTIVE_NODES; *p; p++) {
        if (*p >= '0' && *p < '0' + NODE_COUNT) s_active |= 1u << (*p - '0');
    }
    if (!(s_active & 1)) {
        ESP_LOGW(TAG, "N0 must be in use (it starts every cycle) — adding it");
        s_active |= 1;
    }
}

static int node_from_mac(const uint8_t *mac)
{
    for (int i = 0; i < NODE_COUNT; i++) {
        if (memcmp(mac, NODE_MACS[i], 6) == 0) return i;
    }
    return -1;
}

static void put_u32(uint8_t *p, uint32_t v)
{
    p[0] = v & 0xff; p[1] = (v >> 8) & 0xff; p[2] = (v >> 16) & 0xff; p[3] = (v >> 24) & 0xff;
}

static void put_f32(uint8_t *p, float v)
{
    uint32_t bits;
    memcpy(&bits, &v, 4);
    put_u32(p, bits);
}

/*
 * Mean amplitude over the usable LLTF subcarriers.
 *
 * The buffer holds signed byte pairs, one pair per subcarrier. Magnitude is
 * the same whichever of the pair is real and which is imaginary. Subcarrier 0
 * is DC and 27..37 are the guard band, so they are skipped.
 */
static float packet_amp(const int8_t *buf, int len, bool first_word_invalid)
{
    int subcarriers = len / 2;
    if (subcarriers > 64) subcarriers = 64;      /* LLTF only */
    int start = first_word_invalid ? 2 : 1;      /* first 4 bytes can be junk */
    float sum = 0.0f;
    int used = 0;
    for (int i = start; i < subcarriers; i++) {
        if (i >= 27 && i <= 37) continue;
        float a = (float) buf[i * 2];
        float b = (float) buf[i * 2 + 1];
        sum += sqrtf(a * a + b * b);
        used++;
    }
    return used ? sum / (float) used : 0.0f;
}

static inline int64_t ms_now(void) { return esp_timer_get_time() / 1000; }

static void clear_acc(void)
{
    portENTER_CRITICAL(&s_mux);
    memset(s_acc, 0, sizeof(s_acc));
    portEXIT_CRITICAL(&s_mux);
}

/* ---------------- CSI ---------------- */

static void csi_cb(void *ctx, wifi_csi_info_t *info)
{
    s_csi_cb++;                      /* before every other test */
    if (!info || !info->buf || info->len < 16) { s_csi_bad++; return; }
    int tx = node_from_mac(info->mac);
    if (tx < 0) { s_csi_foreign++; return; }   /* the AP, or a stranger */
    if (tx == s_node_id) return;

    float amp = packet_amp(info->buf, info->len, info->first_word_invalid);
    if (amp <= 0.0f) { s_csi_zero++; return; }

    s_csi_ok++;
    portENTER_CRITICAL(&s_mux);
    s_acc[tx].n++;
    s_acc[tx].sum  += amp;
    s_acc[tx].sum2 += (double) amp * (double) amp;
    s_acc[tx].rssi_sum += info->rx_ctrl.rssi;
    portEXIT_CRITICAL(&s_mux);
}

static void csi_start(void)
{
    wifi_csi_config_t cfg;
    memset(&cfg, 0, sizeof(cfg));
    /*
     * LLTF only. Capturing HT-LTF as well was measured on these boards and was
     * worse on every axis: CSI yield 6.6% -> 10.5%, but ESP-NOW throughput
     * halved (128 -> 56 frames/s) and transmit failures went 340 -> 1339. The
     * larger CSI buffers starve the Wi-Fi driver's buffer pool.
     */
    cfg.lltf_en = true;
    cfg.htltf_en = false;
    cfg.stbc_htltf2_en = false;
    cfg.ltf_merge_en = true;
    cfg.channel_filter_en = true;
    cfg.manu_scale = false;

#if CONFIG_MESHCUE_PROMISCUOUS
    ESP_ERROR_CHECK(esp_wifi_set_promiscuous(true));
    const char *promisc = "on";
#else
    const char *promisc = "off";      /* a Kconfig bool is undefined when off,
                                         so this cannot be a ternary */
#endif
    ESP_ERROR_CHECK(esp_wifi_set_csi_config(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_csi_rx_cb(csi_cb, NULL));
    ESP_ERROR_CHECK(esp_wifi_set_csi(true));
    ESP_LOGI(TAG, "CSI capture on (promiscuous %s)", promisc);
}

/* ---------------- ESP-NOW ---------------- */

static void now_recv_cb(const esp_now_recv_info_t *info, const uint8_t *data, int len)
{
    s_now_rx++;
    if (len != PROBE_LEN || memcmp(data, PROBE_MAGIC, 4) != 0) return;
    int tx = node_from_mac(info->src_addr);
    if (tx < 0 || tx == s_node_id) {
        if (tx < 0 && !s_stray_seen) {
            memcpy(s_stray, info->src_addr, 6);
            s_stray_seen = true;    /* a MeshCue probe from a MAC not in NODE_MACS */
        }
        return;
    }
    s_now_ok++;

    probe_evt_t e = {
        .tx = (uint8_t) tx,
        .last = data[11],
        .cycle = (uint32_t) data[6] | ((uint32_t) data[7] << 8) |
                 ((uint32_t) data[8] << 16) | ((uint32_t) data[9] << 24),
    };
    /* this runs in the Wi-Fi task, so a plain non-blocking send is right */
    xQueueSend(s_evq, &e, 0);
}

/* ESP-IDF v5.5 passes wifi_tx_info_t here, not the peer address. */
static void now_send_cb(const wifi_tx_info_t *info, esp_now_send_status_t status)
{
    (void) info;
    (void) status;                     /* broadcast is never acknowledged */
    xSemaphoreGive(s_tx_done);
}

static void now_start(void)
{
    s_tx_done = xSemaphoreCreateBinary();
    ESP_ERROR_CHECK(esp_now_init());
    ESP_ERROR_CHECK(esp_now_register_recv_cb(now_recv_cb));
    ESP_ERROR_CHECK(esp_now_register_send_cb(now_send_cb));

    esp_now_peer_info_t peer;
    memset(&peer, 0, sizeof(peer));
    memcpy(peer.peer_addr, BROADCAST, 6);
    peer.channel = 0;                 /* whatever channel the AP put us on */
    peer.ifidx = WIFI_IF_STA;
    peer.encrypt = false;
    ESP_ERROR_CHECK(esp_now_add_peer(&peer));

#if CONFIG_MESHCUE_FIX_TX_RATE
    /*
     * Pin every probe to one legacy OFDM rate. Two reasons: Espressif's own
     * CSI examples fix the rate, and rate adaptation changes the PHY format
     * between probes, which makes their amplitudes incomparable — noise in a
     * system whose whole output is a comparison of amplitudes.
     */
    esp_now_rate_config_t rc = {
        .phymode = WIFI_PHY_MODE_11G,
        .rate    = WIFI_PHY_RATE_6M,
        .ersu    = false,
        .dcm     = false,
    };
    esp_err_t rerr = esp_now_set_peer_rate_config(BROADCAST, &rc);
    if (rerr != ESP_OK) {
        ESP_LOGW(TAG, "could not pin the probe rate (%s) — carrying on",
                 esp_err_to_name(rerr));
    } else {
        ESP_LOGI(TAG, "probe rate pinned to 6 Mbit/s legacy OFDM");
    }
#endif
}

/* ---------------- Wi-Fi ---------------- */

static void wifi_evt(void *arg, esp_event_base_t base, int32_t id, void *data)
{
    if (base == WIFI_EVENT && id == WIFI_EVENT_STA_START) {
        esp_wifi_connect();
    } else if (base == WIFI_EVENT && id == WIFI_EVENT_STA_DISCONNECTED) {
        xEventGroupClearBits(s_wifi_events, WIFI_GOT_IP);
        ESP_LOGW(TAG, "disconnected from AP, retrying");
        vTaskDelay(pdMS_TO_TICKS(500));
        esp_wifi_connect();
    } else if (base == IP_EVENT && id == IP_EVENT_STA_GOT_IP) {
        ip_event_got_ip_t *e = (ip_event_got_ip_t *) data;
        ESP_LOGI(TAG, "joined %s, ip " IPSTR, CONFIG_MESHCUE_WIFI_SSID, IP2STR(&e->ip_info.ip));
        xEventGroupSetBits(s_wifi_events, WIFI_GOT_IP);
    }
}

static void wifi_start(void)
{
    s_wifi_events = xEventGroupCreate();
    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());
    esp_netif_create_default_wifi_sta();

    wifi_init_config_t ic = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&ic));
    ESP_ERROR_CHECK(esp_event_handler_instance_register(WIFI_EVENT, ESP_EVENT_ANY_ID, wifi_evt, NULL, NULL));
    ESP_ERROR_CHECK(esp_event_handler_instance_register(IP_EVENT, IP_EVENT_STA_GOT_IP, wifi_evt, NULL, NULL));

    wifi_config_t wc;
    memset(&wc, 0, sizeof(wc));
    strncpy((char *) wc.sta.ssid, CONFIG_MESHCUE_WIFI_SSID, sizeof(wc.sta.ssid) - 1);
    strncpy((char *) wc.sta.password, CONFIG_MESHCUE_WIFI_PASSWORD, sizeof(wc.sta.password) - 1);
    wc.sta.threshold.authmode = WIFI_AUTH_WPA2_PSK;

    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_set_config(WIFI_IF_STA, &wc));
    ESP_ERROR_CHECK(esp_wifi_start());
    /* power save would ruin both the CSI and the slot timing */
    ESP_ERROR_CHECK(esp_wifi_set_ps(WIFI_PS_NONE));
    /* full output browns out boards running off a laptop USB port */
    ESP_ERROR_CHECK(esp_wifi_set_max_tx_power(CONFIG_MESHCUE_TX_POWER_DBM * 4));
    ESP_LOGI(TAG, "tx power %d dBm", CONFIG_MESHCUE_TX_POWER_DBM);
}

/* ---------------- reporting ---------------- */

static void udp_start(void)
{
    s_sock = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s_sock < 0) {
        ESP_LOGE(TAG, "socket() failed: %d", errno);
        return;
    }
    memset(&s_pi, 0, sizeof(s_pi));
    s_pi.sin_family = AF_INET;
    s_pi.sin_port = htons(CONFIG_MESHCUE_PI_PORT);
    s_pi.sin_addr.s_addr = inet_addr(CONFIG_MESHCUE_PI_IP);
    ESP_LOGI(TAG, "reporting to %s:%d", CONFIG_MESHCUE_PI_IP, CONFIG_MESHCUE_PI_PORT);
}

/*
 * A measurement report consumes the accumulator; a keepalive carries no
 * records and leaves it alone. The distinction matters: an early version
 * reported on every recovery timeout and cleared the accumulator with it,
 * throwing away probes that had been captured and making the loss figure
 * meaningless.
 */
static void send_report(uint32_t cycle, bool keepalive)
{
    acc_t snap[NODE_COUNT];
    memset(snap, 0, sizeof(snap));
    if (!keepalive) {
        portENTER_CRITICAL(&s_mux);
        memcpy(snap, s_acc, sizeof(snap));
        memset(s_acc, 0, sizeof(s_acc));
        portEXIT_CRITICAL(&s_mux);
    }

    uint8_t buf[REPORT_HDR + NODE_COUNT * REPORT_REC];
    memcpy(buf, REPORT_MAGIC, 4);
    buf[4] = 1;
    buf[5] = (uint8_t) s_node_id;
    put_u32(&buf[6], cycle);

    int n = 0;
    for (int tx = 0; keepalive ? false : tx < NODE_COUNT; tx++) {
        if (tx == s_node_id) continue;
        uint8_t *r = &buf[REPORT_HDR + n * REPORT_REC];
        uint32_t cnt = snap[tx].n;
        float mean = cnt ? (float) (snap[tx].sum / cnt) : 0.0f;
        float var = 0.0f;
        if (cnt > 1) {
            double m = snap[tx].sum / cnt;
            double v = snap[tx].sum2 / cnt - m * m;
            var = v > 0.0 ? (float) v : 0.0f;
        }
        r[0] = (uint8_t) tx;
        r[1] = cnt > 255 ? 255 : (uint8_t) cnt;
        r[2] = (uint8_t) (int8_t) (cnt ? snap[tx].rssi_sum / (int32_t) cnt : 0);
        r[3] = 0;
        put_f32(&r[4], mean);
        put_f32(&r[8], var);
        n++;
    }
    buf[10] = (uint8_t) n | (keepalive ? 0x80 : 0);

    if (s_sock >= 0) {
        int len = REPORT_HDR + n * REPORT_REC;
        if (sendto(s_sock, buf, len, 0, (struct sockaddr *) &s_pi, sizeof(s_pi)) < 0) {
            ESP_LOGW(TAG, "report send failed: %d", errno);
        }
    }
}

/* ---------------- round robin ---------------- */

static void send_slot(uint32_t cycle)
{
    uint8_t p[PROBE_LEN];
    memcpy(p, PROBE_MAGIC, 4);
    p[4] = 1;
    p[5] = (uint8_t) s_node_id;
    put_u32(&p[6], cycle);

    /*
     * Pace against the radio, not against the clock. Firing twelve probes at a
     * fixed 3 ms regardless of whether the previous one had left meant a
     * measured 26% of sends returned ESP_ERR_ESPNOW_NO_MEM — the queue was
     * simply full — so a quarter of every burst never reached the air and the
     * loss figure was measuring our own impatience.
     */
    for (int i = 0; i < PROBES_PER_SLOT; i++) {
        p[10] = (uint8_t) i;
        p[11] = (i == PROBES_PER_SLOT - 1) ? 1 : 0;

        esp_err_t terr = ESP_OK;
        for (int attempt = 0; attempt < 4; attempt++) {
            xSemaphoreTake(s_tx_done, 0);          /* drop a stale completion */
            terr = esp_now_send(BROADCAST, p, sizeof(p));
            if (terr != ESP_ERR_ESPNOW_NO_MEM) break;
            vTaskDelay(pdMS_TO_TICKS(2));          /* let the queue drain */
        }
        if (terr != ESP_OK) {
            if (s_tx_fail++ == 0) {
                ESP_LOGE(TAG, "esp_now_send failed: %s", esp_err_to_name(terr));
            }
            continue;
        }
        /* wait for this one to actually go out before queueing the next */
        xSemaphoreTake(s_tx_done, pdMS_TO_TICKS(20));
        vTaskDelay(pdMS_TO_TICKS(PROBE_GAP_MS));
    }

}

static void meshcue_task(void *arg)
{
    xEventGroupWaitBits(s_wifi_events, WIFI_GOT_IP, pdFALSE, pdTRUE, portMAX_DELAY);
    udp_start();
    clear_acc();

    /*
     * Two nodes matter to each of us: the one whose burst is our cue to
     * transmit, and the last node, whose burst ends the cycle. For N0 they are
     * the same node.
     */
    /* With a node out of use, the next one up follows whoever is before the
       gap, and the last one in use ends the cycle. */
    int prev_id = s_node_id;
    for (int k = 1; k < NODE_COUNT; k++) {
        int c = (s_node_id + NODE_COUNT - k) % NODE_COUNT;
        if (node_active(c)) { prev_id = c; break; }
    }
    int tail_id = 0;
    for (int c = 0; c < NODE_COUNT; c++) if (node_active(c)) tail_id = c;
    /* A board flashed for a set it is not part of listens and reports, but
       never transmits — it would only collide with the real slots. */
    const bool i_transmit = node_active(s_node_id);
    ESP_LOGI(TAG, "round robin: after N%d, tail N%d%s", prev_id, tail_id,
             i_transmit ? "" : " (this node is not in use: listening only)");

    int64_t  last_any   = ms_now();   /* anything at all heard               */
    int64_t  last_prev  = 0;          /* a probe from prev_id, this cycle    */
    int64_t  last_tail  = 0;          /* a probe from tail_id, this cycle    */
    bool     prev_done  = false;      /* ...and it was their final probe     */
    bool     tail_done  = false;
    uint32_t sent_cycle = UINT32_MAX; /* cycle whose slot I have transmitted */
    int64_t  next_stat  = ms_now() + 2000;
    int64_t  stat_at    = ms_now();      /* window start, for per-second rates */
    int64_t  cycle_start = ms_now();
    uint32_t stat_now = 0, stat_cb = 0, stat_ok = 0, stat_cyc = 0;

    if (s_node_id == 0) {
        s_cycle = 1;
        ESP_LOGI(TAG, "starting cycles as master");
        send_slot(s_cycle);
        sent_cycle = s_cycle;
        last_any = ms_now();
    }

    for (;;) {
        probe_evt_t e;
        if (xQueueReceive(s_evq, &e, pdMS_TO_TICKS(POLL_MS)) == pdTRUE) {
            s_quiet = 0;
            last_any = ms_now();

            if (e.cycle != s_cycle) {       /* resync to whoever is driving */
                /*
                 * The cycle moved on without my report going out, because its
                 * tail never transmitted (a dead board, or one still on old
                 * firmware waiting for it). Send it now. Without this a node
                 * whose silence timeout loses the race to N0's next cycle
                 * never reports at all, and shows as offline for good.
                 */
                if (!s_reported && s_cycle != 0) {
                    send_report(s_cycle, false);
                }
                s_cycle    = e.cycle;
                s_reported = false;
                last_prev  = 0;
                last_tail  = 0;
                prev_done  = false;
                tail_done  = false;
            }
            if (e.tx == prev_id) { last_prev = ms_now(); if (e.last) prev_done = true; }
            if (e.tx == tail_id) { last_tail = ms_now(); if (e.last) tail_done = true; }
        }

        int64_t now = ms_now();

        /*
         * My turn. Waiting strictly for my predecessor's *last* probe made the
         * whole round robin hinge on one packet: lose it and the mesh stalled
         * until the recovery timeout. Silence from them says they finished
         * just as well, and costs PREV_QUIET_MS instead of CYCLE_TIMEOUT_MS.
         */
        if (i_transmit && s_node_id != 0 && sent_cycle != s_cycle && last_prev != 0 &&
            now - last_prev >= (prev_done ? SLOT_GAP_MS : PREV_QUIET_MS)) {
            send_slot(s_cycle);
            sent_cycle = s_cycle;
            last_any = ms_now();
            now = last_any;
        }

        /* Has the last node finished? Same reasoning: heard it, or it is quiet. */
        bool tail_finished;
        if (s_node_id == tail_id) {
            tail_finished = (sent_cycle == s_cycle);
        } else {
            tail_finished = last_tail != 0 &&
                            (tail_done || now - last_tail >= PREV_QUIET_MS);
        }

        if (tail_finished && !s_reported) {
            send_report(s_cycle, false);
            s_reported = true;
        }

        /*
         * N0 opens the next cycle once the last node is done — but no sooner
         * than CYCLE_PERIOD_MS after the last one started. The radio yields
         * only about 5.5 CSI measurements a second however hard we probe, so
         * running cycles faster than that just produces frames with no
         * measurement in them. Pace the cycle to the data, not to the airtime.
         */
        if (s_node_id == 0 && tail_finished) {
            int64_t due = cycle_start + CYCLE_PERIOD_MS;
            int64_t t_now = ms_now();
            vTaskDelay(pdMS_TO_TICKS(t_now < due ? (uint32_t) (due - t_now)
                                                 : CYCLE_GUARD_MS));
            cycle_start = ms_now();
            s_cycle++;
            s_reported = false;
            last_prev  = 0;
            last_tail  = 0;
            prev_done  = false;
            tail_done  = false;
            if (s_cycle % 100 == 0) ESP_LOGI(TAG, "cycle %" PRIu32, s_cycle);
            send_slot(s_cycle);
            sent_cycle = s_cycle;
            last_any = ms_now();
        }

        /*
         * Total silence: a node is missing, or the token was dropped twice
         * over. Recover, and send a keepalive so the dashboard still shows us
         * alive without pretending we measured anything.
         */
        if (ms_now() - last_any >= CYCLE_TIMEOUT_MS) {
            send_report(s_cycle, s_reported);
            s_reported = true;
            last_any = ms_now();

            if (s_node_id == 0) {
                s_cycle++;
                s_reported = false;
                last_prev  = 0;
                last_tail  = 0;
                prev_done  = false;
                tail_done  = false;
                if (s_cycle % 100 == 0) ESP_LOGI(TAG, "cycle %" PRIu32 " (short-handed)", s_cycle);
                send_slot(s_cycle);
                sent_cycle = s_cycle;
                last_any = ms_now();
            } else if (++s_quiet % 10 == 0) {
                ESP_LOGW(TAG, "heard nothing for %" PRIu32 " timeouts — node %d silent?",
                         s_quiet, prev_id);
            }
        }

        if (ms_now() >= next_stat) {
            next_stat = ms_now() + 2000;
            /* heap included because NO_MEM failures showed up only after a
               minute of running — a number that falls over time is the tell */
            /*
             * Rates, not just totals. What matters for this system is CSI
             * samples per link per second — the ratio of CSI to probes is
             * misleading, because the radio does not produce one CSI per
             * probe however many we send.
             */
            int64_t win = ms_now() - stat_at;
            if (win < 1) win = 1;
            #define PER_S(delta) ((uint32_t) (((uint64_t) (delta) * 1000) / (uint64_t) win))
            ESP_LOGI(TAG, "per sec: espnow %" PRIu32 "  csi %" PRIu32 " (used %" PRIu32 ")  cycles %" PRIu32
                          " | cb %" PRIu32 " = used %" PRIu32 " + bad %" PRIu32 " + foreign %" PRIu32 " + zero %" PRIu32
                          ", txfail %" PRIu32 ", heap %" PRIu32 "/%" PRIu32,
                     PER_S(s_now_rx - stat_now), PER_S(s_csi_cb - stat_cb), PER_S(s_csi_ok - stat_ok),
                     PER_S(s_cycle - stat_cyc),
                     s_csi_cb, s_csi_ok, s_csi_bad, s_csi_foreign, s_csi_zero,
                     s_tx_fail,
                     (uint32_t) esp_get_free_heap_size(),
                     (uint32_t) esp_get_minimum_free_heap_size());
            #undef PER_S
            stat_at = ms_now();
            stat_now = s_now_rx; stat_cb = s_csi_cb; stat_ok = s_csi_ok; stat_cyc = s_cycle;
            if (s_stray_seen) {
                ESP_LOGW(TAG, "probe from %02x:%02x:%02x:%02x:%02x:%02x is not in NODE_MACS",
                         s_stray[0], s_stray[1], s_stray[2], s_stray[3], s_stray[4], s_stray[5]);
                s_stray_seen = false;
            }
        }
    }
}

/* ---------------- entry ---------------- */

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);

    uint8_t mac[6];
    ESP_ERROR_CHECK(esp_read_mac(mac, ESP_MAC_WIFI_STA));
    s_node_id = node_from_mac(mac);
    if (s_node_id < 0) {
        s_node_id = CONFIG_MESHCUE_FALLBACK_NODE_ID;
        ESP_LOGW(TAG, "MAC %02x:%02x:%02x:%02x:%02x:%02x is not in NODE_MACS — using node id %d from menuconfig",
                 mac[0], mac[1], mac[2], mac[3], mac[4], mac[5], s_node_id);
    }
    ESP_LOGI(TAG, "=== MeshCue node N%d (%02x:%02x:%02x:%02x:%02x:%02x) ===",
             s_node_id, mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
    ESP_LOGI(TAG, "%d probes per slot, %d ms apart", PROBES_PER_SLOT, PROBE_GAP_MS);
    parse_active();
    ESP_LOGI(TAG, "nodes in use: \"%s\"", CONFIG_MESHCUE_ACTIVE_NODES);
    /* So "did my flash take?" is a thing you read, not a thing you assume. */
    ESP_LOGI(TAG, "firmware built %s %s (proto v%d, keepalive-aware)",
             __DATE__, __TIME__, 1);

    s_evq = xQueueCreate(32, sizeof(probe_evt_t));

    wifi_start();
    csi_start();
    now_start();

    xTaskCreate(meshcue_task, "meshcue", 4096, NULL, 5, NULL);
}
