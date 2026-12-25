/* FreeRTOS port for the ESP8266 (Xtensa LX106, call0 ABI), written for this
 * benchmark. It uses the same register frame, vectors, and software-interrupt
 * context switch as the ferrOS port, so the kernels are compared, not the ports. */
#ifndef PORTMACRO_H
#define PORTMACRO_H
#include <stdint.h>
#include <stddef.h>
#define portCHAR char
#define portFLOAT float
#define portDOUBLE double
#define portLONG long
#define portSHORT short
#define portSTACK_TYPE uint32_t
#define portBASE_TYPE long
typedef portSTACK_TYPE StackType_t;
typedef long BaseType_t;
typedef unsigned long UBaseType_t;
typedef uint32_t TickType_t;
#define portMAX_DELAY ((TickType_t)0xffffffffUL)
#define portTICK_TYPE_IS_ATOMIC 1
#define portSTACK_GROWTH (-1)
#define portTICK_PERIOD_MS ((TickType_t)1000 / configTICK_RATE_HZ)
#define portBYTE_ALIGNMENT 16
#define portNOP() __asm volatile("nop")
#define portINLINE inline
#define portFORCE_INLINE inline __attribute__((always_inline))

static portFORCE_INLINE uint32_t ulPortRaise(void) { uint32_t p; __asm volatile("rsil %0, 15" : "=a"(p)::"memory"); return p; }
static portFORCE_INLINE void vPortRestore(uint32_t p) { __asm volatile("wsr %0, ps\n rsync" :: "a"(p) : "memory"); }
#define portDISABLE_INTERRUPTS() ((void)ulPortRaise())
#define portENABLE_INTERRUPTS() do { uint32_t p_; __asm volatile("rsil %0, 0" : "=a"(p_)::"memory"); } while (0)
#define portSET_INTERRUPT_MASK_FROM_ISR() ulPortRaise()
#define portCLEAR_INTERRUPT_MASK_FROM_ISR(x) vPortRestore(x)
void vPortEnterCritical(void);
void vPortExitCritical(void);
#define portENTER_CRITICAL() vPortEnterCritical()
#define portEXIT_CRITICAL() vPortExitCritical()

extern volatile uint32_t ulPortSwitch;
static portFORCE_INLINE uint32_t ulPortMasked(void) { uint32_t p; __asm volatile("rsr %0, ps" : "=a"(p)); return p & 15; }
static portFORCE_INLINE void vPortPend(void) {
    ulPortSwitch = 1;
    __asm volatile("wsr %0, intset\n rsync" :: "a"(1 << 7) : "memory");
}
/* From a task: wait for the interrupt, which can be a few instructions late. */
#define portYIELD() do { vPortPend(); if (ulPortMasked() == 0) while (ulPortSwitch) {} } while (0)
#define portYIELD_FROM_ISR(x) do { if (x) ulPortSwitch = 1; } while (0)
#define portEND_SWITCHING_ISR(x) portYIELD_FROM_ISR(x)

#if configUSE_PORT_OPTIMISED_TASK_SELECTION == 1
#define portRECORD_READY_PRIORITY(p, r) (r) |= (1UL << (p))
#define portRESET_READY_PRIORITY(p, r) (r) &= ~(1UL << (p))
#define portGET_HIGHEST_PRIORITY(t, r) t = (31UL - (uint32_t)__builtin_clz(r))
#endif
#define portTASK_FUNCTION_PROTO(f, p) void f(void *p)
#define portTASK_FUNCTION(f, p) void f(void *p)
#define portMEMORY_BARRIER() __asm volatile("" ::: "memory")
#endif
