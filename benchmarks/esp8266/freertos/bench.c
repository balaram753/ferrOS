/* FreeRTOS side of the ferros vs FreeRTOS benchmark. ESP8266 version; mirrors examples/esp8266_bench.rs. */
#include <string.h>
#include "FreeRTOS.h"
#include "task.h"
#include "semphr.h"
#include "queue.h"
#include "event_groups.h"
#define N 1000u
#define MAIN 2
#define HIGH 3
#define REG(a) (*(volatile uint32_t *)(a))
static inline uint32_t cc(void) { uint32_t v; __asm volatile("rsr %0, ccount" : "=a"(v)); return v; }
void vPortSetTick(uint32_t cycles);
extern volatile uint32_t benchPending;
#define TICK (configCPU_CLOCK_HZ / configTICK_RATE_HZ)

static SemaphoreHandle_t A, B, U, YS, MS, IS, M;
static StaticSemaphore_t bA, bB, bU, bYS, bMS, bIS, bM;
static QueueHandle_t QU, QH; static StaticQueue_t bQU, bQH; static uint32_t sQU[8], sQH[8];
static EventGroupHandle_t EV; static StaticEventGroup_t bEV;
static volatile uint32_t CNT, T0, SUM, Mv;
static TaskHandle_t hNotify;

static void putch(char c) {
    while (((REG(0x6000001C) >> 16) & 0xFF) >= 126) {}
    REG(0x60000000) = (uint32_t)c;
#ifdef QEMU
    register uint32_t a2 __asm("a2") = 4, a3 __asm("a3") = 1, a4 __asm("a4") = (uint32_t)&c, a5 __asm("a5") = 1;
    __asm volatile(".byte 0x00, 0x51, 0x00" : "+a"(a2), "+a"(a3) : "a"(a4), "a"(a5) : "memory");
#endif
}
static void puts_(const char *s) { while (*s) putch(*s++); }
static void putn(uint32_t v) { char b[10]; int i = 10; do { b[--i] = '0' + v % 10; v /= 10; } while (v); while (i < 10) putch(b[i++]); }
static void die(int ok) {
#ifdef QEMU
    register uint32_t a2 __asm("a2") = 1, a3 __asm("a3") = !ok;
    __asm volatile(".byte 0x00, 0x51, 0x00" :: "a"(a2), "a"(a3));
#endif
    (void)ok; ulPortRaise(); for (;;) {}
}
void bench_fault(uint32_t sp, uint32_t cause) { puts_("FAULT "); putn(cause); putch(' '); putn(sp); putch('\n'); die(0); }
/* Measurements run without the tick unless they say otherwise. */
static uint32_t t_start(void) { vPortSetTick(0); return cc(); }
static void report(const char *n, uint32_t cyc, uint32_t ops) {
    if (CNT != ops) puts_("BAD_COUNT ");
    CNT = 0; puts_("R "); puts_(n); putch(' '); putn(cyc); putch(' '); putn(ops); putch('\n');
}
#ifdef CHECKED
void vAssertFail(int l) { puts_("ASSERT "); putn((uint32_t)l); putch('\n'); die(0); }
void vApplicationStackOverflowHook(TaskHandle_t t, char *n) { (void)t; puts_("OVERFLOW "); puts_(n); die(0); }
uint64_t ullRunTime(void) {
    static uint32_t last, high; uint32_t s = ulPortRaise(), c = cc();
    if (c < last) high++;
    last = c; uint64_t r = ((uint64_t)high << 32) | c; vPortRestore(s); return r;
}
#endif
static void h_yield(void *p) { for (;;) { xSemaphoreTake(YS, portMAX_DELAY); for (uint32_t i = 0; i < N; i++) { CNT++; taskYIELD(); } } }
static void h_pp(void *p) { for (;;) { xSemaphoreTake(A, portMAX_DELAY); CNT++; xSemaphoreGive(B); } }
static void h_q(void *p) { uint32_t v; for (;;) { xQueueReceive(QH, &v, portMAX_DELAY); CNT++; } }
static void h_ev(void *p) { for (;;) { xEventGroupWaitBits(EV, 1, pdTRUE, pdFALSE, portMAX_DELAY); CNT++; } }
static void h_susp(void *p) { for (;;) { vTaskSuspend(NULL); CNT++; } }
static void h_mtx(void *p) { for (;;) { xSemaphoreTake(MS, portMAX_DELAY); xSemaphoreTake(M, portMAX_DELAY); Mv++; CNT++; xSemaphoreGive(M); } }
static void h_isr(void *p) { for (;;) { xSemaphoreTake(IS, portMAX_DELAY); uint32_t t = cc(); SUM += t - T0; CNT++; } }
static void h_not(void *p) { for (;;) { ulTaskNotifyTake(pdTRUE, portMAX_DELAY); CNT++; } }
static volatile uint32_t scan_mode; static void scan_isr(void);
void benchIRQ(void) { if (scan_mode) { scan_isr(); return; } T0 = cc(); BaseType_t w = pdFALSE; xSemaphoreGiveFromISR(IS, &w); portYIELD_FROM_ISR(w); }

static inline void fire(void) { benchPending = 1; __asm volatile("wsr %0, intset\n rsync" :: "a"(1 << 7) : "memory"); while (benchPending) {} }
#define LOOP 4
static __attribute__((noinline)) void spin(uint32_t n) { __asm volatile("1: addi %0, %0, -1\n bnez %0, 1b" : "+a"(n)); }

/* Simulated network scan. An interrupt delivers 802.11 beacon frames, a parser
 * task decodes them into an access point table, and the bench task waits for the
 * result. There is no radio: both kernels receive the same generated frames. */
#define FRAMES 1300u
#define APS 24u
#define FLEN 64u
typedef struct { uint8_t bssid[6]; uint8_t ssid[12]; uint8_t ssid_len, chan; int8_t rssi; uint32_t seen; } ap_t;
static uint8_t pool[8][FLEN]; static ap_t table[32]; static uint32_t naps, scan_n, dropped, wake_sum, wake_max;
static uint32_t stamp[8]; static QueueHandle_t FQ; static StaticQueue_t bFQ; static uint32_t sFQ[8];
static SemaphoreHandle_t SD, TM; static StaticSemaphore_t bSD, bTM;
static void make_beacon(uint8_t *f, uint32_t n) {
    uint32_t ap = (n * 7) % APS;
    f[0] = 0x80; f[1] = 0; f[4] = 0xFF;
    f[16] = 0x02; f[17] = 0x11; f[18] = 0x22; f[19] = 0x33; f[20] = 0x44; f[21] = (uint8_t)ap;
    f[36] = 0; f[37] = 5; f[38] = 'n'; f[39] = 'e'; f[40] = 't'; f[41] = (uint8_t)('0' + ap / 10); f[42] = (uint8_t)('0' + ap % 10);
    f[43] = 1; f[44] = 4; f[45] = 0x82; f[46] = 0x84; f[47] = 0x8B; f[48] = 0x96;
    f[49] = 3; f[50] = 1; f[51] = (uint8_t)(1 + ap % 13);
    f[63] = (uint8_t)(-(int)(40 + (n * 13) % 50));
}
static void scan_isr(void) {
    uint32_t n = scan_n++, slot = n & 7; stamp[slot] = cc();
    BaseType_t w = pdFALSE; if (xQueueSendFromISR(FQ, &slot, &w) != pdTRUE) dropped++;
    portYIELD_FROM_ISR(w);
}
static int parse(const uint8_t *f) {
    if (f[0] != 0x80) return 0;
    const uint8_t *ssid = 0; uint32_t sl = 0, ch = 0, i = 36;
    while (i + 2 <= FLEN - 1) {
        uint32_t id = f[i], len = f[i + 1];
        if (id == 0) { ssid = f + i + 2; sl = len; } else if (id == 3) { ch = f[i + 2]; break; }
        i += 2 + len;
    }
    if (!ssid || !ch || sl > 12) return 0;
    uint32_t k; for (k = 0; k < naps; k++) {
        uint32_t j = 0; while (j < 6 && table[k].bssid[j] == f[16 + j]) j++;
        if (j == 6) break;
    }
    if (k == 32) return 0;
    ap_t *a = &table[k];
    if (k == naps) { naps++; for (uint32_t j = 0; j < 6; j++) a->bssid[j] = f[16 + j]; for (uint32_t j = 0; j < sl; j++) a->ssid[j] = ssid[j]; a->ssid_len = (uint8_t)sl; a->chan = (uint8_t)ch; a->rssi = -128; }
    if ((int8_t)f[63] > a->rssi) a->rssi = (int8_t)f[63];
    a->seen++; return 1;
}
static void h_scan(void *p) {
    uint32_t slot, got = 0;
    for (;;) {
        xQueueReceive(FQ, &slot, portMAX_DELAY);
        uint32_t w = cc() - stamp[slot]; wake_sum += w; if (w > wake_max) wake_max = w;
        xSemaphoreTake(TM, portMAX_DELAY); CNT += (uint32_t)parse(pool[slot]); xSemaphoreGive(TM);
        if (++got == FRAMES) { got = 0; xSemaphoreGive(SD); }
    }
}
static void scan(void);

#define TASK(fn, pr) ({ static StackType_t st[256]; static StaticTask_t tc; xTaskCreateStatic(fn, #fn, 256, NULL, pr, st, &tc); })
static void scan(void) {
    TASK(h_scan, HIGH); scan_mode = 1; uint32_t total = 0;
    vPortSetTick(TICK); /* a real system keeps its tick running */
    for (uint32_t n = 0; n < FRAMES; n++) { make_beacon(pool[n & 7], n); uint32_t t = cc(); fire(); total += cc() - t; }
    xSemaphoreTake(SD, portMAX_DELAY); vPortSetTick(0); scan_mode = 0;
    report("scan_frame", total, FRAMES);
    CNT = FRAMES; report("scan_wake", wake_sum, FRAMES);
    puts_("SCAN aps "); putn(naps); puts_(" dropped "); putn(dropped); puts_(" wake_max "); putn(wake_max); putch('\n');
}
static void bench(void *p) {
    uint32_t t, e, v;
    TASK(h_yield, MAIN); TASK(h_pp, HIGH); TASK(h_q, HIGH); TASK(h_ev, HIGH);
    TaskHandle_t hs = TASK(h_susp, HIGH); TASK(h_mtx, HIGH); TASK(h_isr, HIGH); hNotify = TASK(h_not, HIGH);
    taskYIELD();

    t = t_start(); { uint32_t n = 1000000; __asm volatile("1: addi %0, %0, -1\n bnez %0, 1b" : "+a"(n)); } e = cc() - t; CNT = 1000000; report("calibration", e, 1000000);
    xSemaphoreGive(YS);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { CNT++; taskYIELD(); } e = cc() - t; taskYIELD(); report("yield_switch", e, 2 * N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreGive(U); xSemaphoreTake(U, portMAX_DELAY); CNT++; } e = cc() - t; report("sem_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreTake(M, portMAX_DELAY); Mv++; xSemaphoreGive(M); CNT++; } e = cc() - t; report("mutex_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xQueueSend(QU, &i, portMAX_DELAY); xQueueReceive(QU, &v, portMAX_DELAY); CNT++; } e = cc() - t; report("queue_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreGive(A); xSemaphoreTake(B, portMAX_DELAY); } e = cc() - t; report("sem_pingpong", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xQueueSend(QH, &i, portMAX_DELAY); } e = cc() - t; report("queue_handoff", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xEventGroupSetBits(EV, 1); } e = cc() - t; report("event_wake", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { vTaskResume(hs); } e = cc() - t; report("resume_suspend", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreTake(M, portMAX_DELAY); xSemaphoreGive(MS); Mv++; xSemaphoreGive(M); } e = cc() - t; report("mutex_contended_pi", e, N);
    t_start(); SUM = 0; for (uint32_t i = 0; i < N; i++) { fire(); } e = SUM; report("isr_to_task", e, N);
    /* Cost of one 1 kHz tick: the same loop with and without ticks. */
    t = t_start(); spin(5200000 / LOOP); e = cc() - t;
    vPortSetTick(TICK); t = cc(); spin(5200000 / LOOP); v = cc() - t - e; vPortSetTick(0); CNT = 100; report("tick_isr", v, 100);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xTaskNotifyGive(hNotify); } e = cc() - t; report("notify_wake", e, N);
    scan();
    puts_("S sem "); putn(sizeof(StaticSemaphore_t)); puts_("\nS mutex_u32 "); putn(sizeof(StaticSemaphore_t) + 4);
    puts_("\nS queue_8xu32 "); putn(sizeof(StaticQueue_t) + 32); puts_("\nS event "); putn(sizeof(StaticEventGroup_t));
    puts_("\nS tcb "); putn(sizeof(StaticTask_t)); puts_("\nDONE\n"); die(1);
}
#ifndef NO_BENCH_MAIN
int main(void) {
    REG(0x60000900) &= ~1u; /* watchdog off */
    REG(0x60000818) = 0; REG(0x60000014) = (configCPU_CLOCK_HZ + 57600) / 115200;
    REG(0x60000020) = 0x1C | (3 << 17); REG(0x60000020) = 0x1C;
    __asm volatile("wsr %0, intclear\n wsr %1, intenable\n rsync" :: "a"(-1), "a"(0xC0));
#ifdef CHECKED
    puts_("\n\nBENCH FreeRTOS+checks\n");
#else
    puts_("\n\nBENCH FreeRTOS\n");
#endif
    A = xSemaphoreCreateBinaryStatic(&bA); B = xSemaphoreCreateBinaryStatic(&bB); U = xSemaphoreCreateBinaryStatic(&bU);
    YS = xSemaphoreCreateBinaryStatic(&bYS); MS = xSemaphoreCreateBinaryStatic(&bMS); IS = xSemaphoreCreateBinaryStatic(&bIS);
    M = xSemaphoreCreateMutexStatic(&bM); QU = xQueueCreateStatic(8, 4, (uint8_t *)sQU, &bQU); QH = xQueueCreateStatic(8, 4, (uint8_t *)sQH, &bQH);
    EV = xEventGroupCreateStatic(&bEV); FQ = xQueueCreateStatic(8, 4, (uint8_t *)sFQ, &bFQ);
    SD = xSemaphoreCreateBinaryStatic(&bSD); TM = xSemaphoreCreateMutexStatic(&bTM);
    static StackType_t st[512]; static StaticTask_t tc; xTaskCreateStatic(bench, "bench", 512, NULL, MAIN, st, &tc);
    vTaskStartScheduler(); for (;;) {}
}
#endif
void *memcpy(void *d, const void *s, size_t n) {
    uint8_t *a = d; const uint8_t *b = s;
    if ((((uint32_t)a | (uint32_t)b) & 3) == 0) for (; n >= 4; n -= 4, a += 4, b += 4) *(uint32_t *)a = *(const uint32_t *)b;
    while (n--) *a++ = *b++;
    return d;
}
void *memset(void *d, int c, size_t n) { uint8_t *a = d; while (n--) *a++ = (uint8_t)c; return d; }
/* 32x32 -> 64 multiply for constant division; the LX106 has no high multiply. */
__attribute__((used)) uint64_t __umulsidi3(uint32_t a, uint32_t b) {
    uint32_t al = a & 0xFFFF, ah = a >> 16, bl = b & 0xFFFF, bh = b >> 16;
    uint32_t ll = al * bl, m = ah * bl + (ll >> 16), m2 = al * bh + (m & 0xFFFF);
    union { struct { uint32_t lo, hi; } w; uint64_t d; } u;
    u.w.lo = (m2 << 16) | (ll & 0xFFFF); u.w.hi = ah * bh + (m >> 16) + (m2 >> 16); return u.d;
}
/* This toolchain's libgcc has no division helpers. Only used outside timed code. */
static uint32_t divmod(uint32_t n, uint32_t d, uint32_t *r) {
    uint32_t q = 0, m = 0;
    for (int i = 31; i >= 0; i--) { m = (m << 1) | ((n >> i) & 1); if (m >= d) { m -= d; q |= 1u << i; } }
    *r = m; return q;
}
__attribute__((used)) uint32_t __udivsi3(uint32_t n, uint32_t d) { uint32_t r; return divmod(n, d, &r); }
__attribute__((used)) uint32_t __umodsi3(uint32_t n, uint32_t d) { uint32_t r; divmod(n, d, &r); return r; }
