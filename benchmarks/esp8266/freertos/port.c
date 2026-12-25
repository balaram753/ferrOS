/* FreeRTOS port layer for the ESP8266. See portmacro.h. */
#include "FreeRTOS.h"
#include "task.h"

volatile uint32_t ulPortSwitch;
static uint32_t nesting = 0xaaaaaaaa;
static uint32_t period, next_tick;
static uint32_t in_isr;
extern volatile uint32_t *volatile pxCurrentTCB;
void benchIRQ(void);
volatile uint32_t benchPending;

static inline uint32_t ccount(void) { uint32_t v; __asm volatile("rsr %0, ccount" : "=a"(v)); return v; }

void vPortEnterCritical(void) { portDISABLE_INTERRUPTS(); nesting++; }
void vPortExitCritical(void) { if (--nesting == 0) portENABLE_INTERRUPTS(); }

static void task_exit(void) { portDISABLE_INTERRUPTS(); for (;;) {} }

StackType_t *pxPortInitialiseStack(StackType_t *top, TaskFunction_t code, void *arg) {
    StackType_t *f = (StackType_t *)(((uint32_t)top & ~15u) - 80);
    for (int i = 0; i < 20; i++) f[i] = 0;
    f[0] = (uint32_t)task_exit;
    f[1] = 0x30; /* UM | EXCM */
    f[2] = (uint32_t)code;
    f[4] = (uint32_t)arg;
    return f;
}

void vPortSetTick(uint32_t cycles) { /* 0 stops the tick */
    uint32_t s = ulPortRaise();
    period = cycles;
    next_tick = ccount() + (cycles ? cycles : 0x7fffffff);
    __asm volatile("wsr %0, ccompare0\n rsync" :: "a"(next_tick));
    vPortRestore(s);
}

BaseType_t xPortStartScheduler(void) {
    ulPortRaise();
    vPortSetTick(configCPU_CLOCK_HZ / configTICK_RATE_HZ);
    ulPortSwitch = 0;
    nesting = 0;
    __asm volatile("mov a2, %0\n j _restore_frame" :: "a"(*pxCurrentTCB) : "a2");
    return 0;
}
void vPortEndScheduler(void) {}

void bench_fault(uint32_t sp, uint32_t cause);
/* Called by the exception vector on the interrupt stack. */
uint32_t port_exception(uint32_t sp, uint32_t cause) {
    if (cause != 4) bench_fault(sp, cause);
    uint32_t pend;
    __asm volatile("rsr %0, interrupt" : "=a"(pend));
    if (pend & (1 << 6)) {
        if (period) {
            do {
                next_tick += period;
                __asm volatile("wsr %0, ccompare0\n rsync" :: "a"(next_tick));
                if (xTaskIncrementTick()) ulPortSwitch = 1;
            } while ((int32_t)(next_tick - ccount()) <= 0);
        } else {
            __asm volatile("wsr %0, ccompare0\n rsync" :: "a"(ccount() + 0x7fffffff));
        }
    }
    if (pend & (1 << 7)) __asm volatile("wsr %0, intclear\n rsync" :: "a"(1 << 7));
    if (benchPending) { benchPending = 0; benchIRQ(); }
    if (ulPortSwitch) {
        ulPortSwitch = 0;
        *pxCurrentTCB = sp;
        vTaskSwitchContext();
        sp = *pxCurrentTCB;
    }
    return sp;
}
