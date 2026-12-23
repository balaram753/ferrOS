/* FreeRTOS side of the ferros vs FreeRTOS benchmark. Mirrors ferros/examples/bench.rs. */
#include "FreeRTOS.h"
#include "task.h"
#include "semphr.h"
#include "queue.h"
#include "event_groups.h"
#define N 1000u
#define MAIN 2
#define HIGH 3
#define REG(a) (*(volatile uint32_t *)(a))
#define CVR REG(0xE000E018)
extern uint32_t _sidata, _sdata, _edata, _sbss, _ebss, _stack_top;
void SVC_Handler(void); void PendSV_Handler(void); void SysTick_Handler(void);

static SemaphoreHandle_t A, B, U, YS, MS, IS, M;
static StaticSemaphore_t bA, bB, bU, bYS, bMS, bIS, bM;
static QueueHandle_t QU, QH; static StaticQueue_t bQU, bQH; static uint32_t sQU[8], sQH[8];
static EventGroupHandle_t EV; static StaticEventGroup_t bEV;
static volatile uint32_t CNT, T0, SUM, Mv;
static TaskHandle_t hNotify;

static void putch(char c) { REG(0x4000C000) = (uint32_t)c; }
static void puts_(const char *s) { while (*s) putch(*s++); }
static void putn(uint32_t v) { char b[10]; int i = 10; do { b[--i] = '0' + v % 10; v /= 10; } while (v); while (i < 10) putch(b[i++]); }
static void die(int ok) {
    register int r0 __asm("r0") = 0x18; register int r1 __asm("r1") = ok ? 0x20026 : 0x20023;
    __asm volatile("bkpt 0xAB" :: "r"(r0), "r"(r1)); for (;;) {}
}
static uint32_t t_start(void) {
    REG(0xE000E010) = 0; REG(0xE000E014) = 0x00FFFFFF; REG(0xE000E018) = 0; REG(0xE000E010) = 7;
    while (CVR == 0) {} return CVR;
}
static void report(const char *n, uint32_t cyc, uint32_t ops) {
    if (CNT != ops) puts_("BAD_COUNT ");
    CNT = 0; puts_("R "); puts_(n); putch(' '); putn(cyc); putch(' '); putn(ops); putch('\n');
}
#ifdef CHECKED
void vAssertFail(int l) { puts_("ASSERT "); putn((uint32_t)l); putch('\n'); die(0); }
void vApplicationStackOverflowHook(TaskHandle_t t, char *n) { (void)t; puts_("OVERFLOW "); puts_(n); die(0); }
uint64_t ullRunTime(void) {
    uint32_t rvr = REG(0xE000E014), c = CVR;
    uint32_t p = (REG(0xE000ED04) >> 26) & 1;
    return ((uint64_t)xTaskGetTickCountFromISR() + p) * (rvr + 1) + (rvr - c);
}
#endif
static void h_yield(void *p) { for (;;) { xSemaphoreTake(YS, portMAX_DELAY); for (uint32_t i = 0; i < N; i++) { CNT++; taskYIELD(); } } }
static void h_pp(void *p) { for (;;) { xSemaphoreTake(A, portMAX_DELAY); CNT++; xSemaphoreGive(B); } }
static void h_q(void *p) { uint32_t v; for (;;) { xQueueReceive(QH, &v, portMAX_DELAY); CNT++; } }
static void h_ev(void *p) { for (;;) { xEventGroupWaitBits(EV, 1, pdTRUE, pdFALSE, portMAX_DELAY); CNT++; } }
static void h_susp(void *p) { for (;;) { vTaskSuspend(NULL); CNT++; } }
static void h_mtx(void *p) { for (;;) { xSemaphoreTake(MS, portMAX_DELAY); xSemaphoreTake(M, portMAX_DELAY); Mv++; CNT++; xSemaphoreGive(M); } }
static void h_isr(void *p) { for (;;) { xSemaphoreTake(IS, portMAX_DELAY); uint32_t t = CVR; SUM += T0 - t; CNT++; } }
static void h_not(void *p) { for (;;) { ulTaskNotifyTake(pdTRUE, portMAX_DELAY); CNT++; } }
void IRQ0_Handler(void) { T0 = CVR; BaseType_t w = pdFALSE; xSemaphoreGiveFromISR(IS, &w); portYIELD_FROM_ISR(w); }

#define TASK(fn, pr) ({ static StackType_t st[256]; static StaticTask_t tc; xTaskCreateStatic(fn, #fn, 256, NULL, pr, st, &tc); })
static void bench(void *p) {
    uint32_t t, e, v;
    TASK(h_yield, MAIN); TASK(h_pp, HIGH); TASK(h_q, HIGH); TASK(h_ev, HIGH);
    TaskHandle_t hs = TASK(h_susp, HIGH); TASK(h_mtx, HIGH); TASK(h_isr, HIGH); hNotify = TASK(h_not, HIGH);
    taskYIELD();
    *(volatile uint8_t *)0xE000E400 = 0x80; REG(0xE000E100) = 1;

    t = t_start(); { uint32_t n = 1000000; __asm volatile("1: subs %0, #1\n bne 1b" : "+l"(n) :: "cc"); } e = t - CVR; CNT = 1000000; report("calibration", e, 1000000);
    xSemaphoreGive(YS);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { CNT++; taskYIELD(); } e = t - CVR; taskYIELD(); report("yield_switch", e, 2 * N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreGive(U); xSemaphoreTake(U, portMAX_DELAY); CNT++; } e = t - CVR; report("sem_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreTake(M, portMAX_DELAY); Mv++; xSemaphoreGive(M); CNT++; } e = t - CVR; report("mutex_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xQueueSend(QU, &i, portMAX_DELAY); xQueueReceive(QU, &v, portMAX_DELAY); CNT++; } e = t - CVR; report("queue_uncontended", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreGive(A); xSemaphoreTake(B, portMAX_DELAY); } e = t - CVR; report("sem_pingpong", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xQueueSend(QH, &i, portMAX_DELAY); } e = t - CVR; report("queue_handoff", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xEventGroupSetBits(EV, 1); } e = t - CVR; report("event_wake", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { vTaskResume(hs); } e = t - CVR; report("resume_suspend", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xSemaphoreTake(M, portMAX_DELAY); xSemaphoreGive(MS); Mv++; xSemaphoreGive(M); } e = t - CVR; report("mutex_contended_pi", e, N);
    t_start(); SUM = 0; for (uint32_t i = 0; i < N; i++) { REG(0xE000E200) = 1; __asm volatile("dsb\n isb"); } e = SUM; report("isr_to_task", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { REG(0xE000ED04) = 1u << 26; __asm volatile("dsb\n isb"); CNT++; } e = t - CVR; report("tick_isr", e, N);
    t = t_start(); for (uint32_t i = 0; i < N; i++) { xTaskNotifyGive(hNotify); } e = t - CVR; report("notify_wake", e, N);
    puts_("S sem "); putn(sizeof(StaticSemaphore_t)); puts_("\nS mutex_u32 "); putn(sizeof(StaticSemaphore_t) + 4);
    puts_("\nS queue_8xu32 "); putn(sizeof(StaticQueue_t) + 32); puts_("\nS event "); putn(sizeof(StaticEventGroup_t));
    puts_("\nS tcb "); putn(sizeof(StaticTask_t)); puts_("\nDONE\n"); die(1);
}
int main(void);
#ifndef NO_BENCH_MAIN
int main(void) {
    A = xSemaphoreCreateBinaryStatic(&bA); B = xSemaphoreCreateBinaryStatic(&bB); U = xSemaphoreCreateBinaryStatic(&bU);
    YS = xSemaphoreCreateBinaryStatic(&bYS); MS = xSemaphoreCreateBinaryStatic(&bMS); IS = xSemaphoreCreateBinaryStatic(&bIS);
    M = xSemaphoreCreateMutexStatic(&bM); QU = xQueueCreateStatic(8, 4, (uint8_t *)sQU, &bQU); QH = xQueueCreateStatic(8, 4, (uint8_t *)sQH, &bQH);
    EV = xEventGroupCreateStatic(&bEV);
    static StackType_t st[512]; static StaticTask_t tc; xTaskCreateStatic(bench, "bench", 512, NULL, MAIN, st, &tc);
    vTaskStartScheduler(); for (;;) {}
}
#endif
void Fault(void) { puts_("FAULT\n"); die(0); }
void Reset_Handler(void) {
    uint32_t *s = &_sidata, *d = &_sdata; while (d < &_edata) *d++ = *s++;
    for (d = &_sbss; d < &_ebss;) *d++ = 0; main();
}
__attribute__((section(".vectors"), used)) void *const vectors[17] = {
    &_stack_top, Reset_Handler, Fault, Fault, Fault, Fault, Fault, 0, 0, 0, 0, SVC_Handler, Fault, 0, PendSV_Handler, SysTick_Handler, IRQ0_Handler };
