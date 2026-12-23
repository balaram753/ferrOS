/* Priority inheritance behaviour check for FreeRTOS (higher number = higher priority). */
#define NO_BENCH_MAIN
#include "bench.c"
static SemaphoreHandle_t M1,M2,G; static StaticSemaphore_t b1,b2,bg; static TaskHandle_t hl,hm; static volatile int go;
static void low(void*p){ xSemaphoreTake(M1,portMAX_DELAY); while(!go) {} xSemaphoreGive(M1); vTaskSuspend(NULL); for(;;); }
static void mid(void*p){ xSemaphoreTake(M2,portMAX_DELAY); xSemaphoreTake(M1,portMAX_DELAY); xSemaphoreGive(M1); xSemaphoreGive(M2); vTaskSuspend(NULL); for(;;); }
static void high(void*p){ xSemaphoreTake(M2,portMAX_DELAY); xSemaphoreGive(M2); vTaskSuspend(NULL); for(;;); }
static void w1(void*p){ xSemaphoreTake(M1,portMAX_DELAY); xSemaphoreGive(M1); vTaskSuspend(NULL); for(;;); }
static void sup(void*p){
  hl=TASK(low,1); vTaskDelay(2); hm=TASK(mid,3); vTaskDelay(2);
  puts_("low after mid(3) blocks on M1: "); putn(uxTaskPriorityGet(hl)); TASK(high,6); vTaskDelay(2);
  puts_("\nafter high(6) blocks on M2: mid="); putn(uxTaskPriorityGet(hm)); puts_(" low="); putn(uxTaskPriorityGet(hl)); go=1; vTaskDelay(5);
  vTaskPrioritySet(NULL,1); xSemaphoreTake(M1,portMAX_DELAY); xSemaphoreTake(M2,portMAX_DELAY); TASK(w1,5);
  puts_("\nholding M1+M2, waiter(5) on M1: me="); putn(uxTaskPriorityGet(NULL)); xSemaphoreGive(M1);
  puts_("\nM1 released, still holding M2 (no waiters): me="); putn(uxTaskPriorityGet(NULL)); xSemaphoreGive(M2);
  puts_("\nboth released: me="); putn(uxTaskPriorityGet(NULL)); puts_("\n"); die(1); }
int main(void){ M1=xSemaphoreCreateMutexStatic(&b1); M2=xSemaphoreCreateMutexStatic(&b2); TASK(sup,7); vTaskStartScheduler(); for(;;); }
